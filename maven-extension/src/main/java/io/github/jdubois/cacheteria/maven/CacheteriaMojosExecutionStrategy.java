package io.github.jdubois.cacheteria.maven;

import static io.github.jdubois.cacheteria.maven.CacheteriaClient.paths;
import static io.github.jdubois.cacheteria.maven.CacheteriaClient.q;
import static io.github.jdubois.cacheteria.maven.CacheteriaClient.strings;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.FileTime;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import javax.inject.Inject;
import javax.inject.Named;
import javax.inject.Singleton;
import org.apache.maven.artifact.Artifact;
import org.apache.maven.execution.ExecutionEvent;
import org.apache.maven.execution.MavenSession;
import org.apache.maven.execution.scope.internal.MojoExecutionScope;
import org.apache.maven.lifecycle.LifecycleExecutionException;
import org.apache.maven.lifecycle.internal.DependencyContext;
import org.apache.maven.lifecycle.internal.ExecutionEventCatapult;
import org.apache.maven.lifecycle.internal.MojoExecutor;
import org.apache.maven.plugin.BuildPluginManager;
import org.apache.maven.plugin.MojoExecution;
import org.apache.maven.plugin.MojoExecutionRunner;
import org.apache.maven.plugin.MojosExecutionStrategy;
import org.apache.maven.project.MavenProject;
import org.apache.maven.project.MavenProjectHelper;
import org.apache.maven.toolchain.ToolchainManager;
import org.eclipse.aether.RepositorySystem;
import org.eclipse.sisu.Priority;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/**
 * Replaces Maven's default mojo execution loop: allow-listed mojos are looked up in the cacheteria
 * engine and skipped on a hit (their outputs and Maven project state are restored); on a miss they
 * run and their new output files and state changes are stored.
 */
@Named
@Singleton
@Priority(10)
public class CacheteriaMojosExecutionStrategy implements MojosExecutionStrategy {

    private static final Logger LOG = LoggerFactory.getLogger("cacheteria");
    private static final boolean TRACE = System.getenv("CACHETERIA_TRACE") != null;

    private final CacheteriaClient client;
    private final MojoExecutor executor;
    private final BuildPluginManager plugins;
    private final RepositorySystem repoSystem;
    private final ToolchainManager toolchainManager;
    private final MojoExecutionScope mojoScope;
    private final MavenProjectHelper projectHelper;
    private final ExecutionEventCatapult catapult;

    @Inject
    public CacheteriaMojosExecutionStrategy(
            CacheteriaClient client,
            MojoExecutor executor,
            BuildPluginManager plugins,
            RepositorySystem repoSystem,
            ToolchainManager toolchainManager,
            MojoExecutionScope mojoScope,
            MavenProjectHelper projectHelper,
            ExecutionEventCatapult catapult) {
        this.client = client;
        this.executor = executor;
        this.plugins = plugins;
        this.repoSystem = repoSystem;
        this.toolchainManager = toolchainManager;
        this.mojoScope = mojoScope;
        this.projectHelper = projectHelper;
        this.catapult = catapult;
    }

    @Override
    public void execute(List<MojoExecution> mojos, MavenSession session, MojoExecutionRunner runner)
            throws LifecycleExecutionException {
        try (ModuleCache module = ModuleCache.plan(mojos, session, client)) {
            executePlan(mojos, session, runner, module);
            if (module != null) {
                module.finish();
            }
        }
    }

    private void executePlan(
            List<MojoExecution> mojos, MavenSession session, MojoExecutionRunner runner, ModuleCache module)
            throws LifecycleExecutionException {
        DependencyContext context = null;
        BuildAnalysis analysis = client.analysis;
        Map<MojoExecution, String> conflicts = null;
        for (MojoExecution m : mojos) {
            client.goals.incrementAndGet();
            Rule rule = Rule.of(m);
            BuildAnalysis.Goal goal = analysis == null ? null : analysis.begin(session, m, rule);
            try {
                boolean active = rule != null && ruleEnabled(rule, session);
                String fresh = rule != null && rule.isTestExecution() ? TestPolicy.freshReason(session, m) : null;
                if (conflicts == null && rule != null && rule.isTestExecution() && client.enabled(session)) {
                    conflicts = TestPlan.conflicts(mojos, session);
                    conflicts.values().stream()
                            .distinct()
                            .forEach(reason -> LOG.warn(
                                    "[cacheteria] {}: {}. Bypassing test cache; check inherited bindings and separate reports and coverage.",
                                    session.getCurrentProject().getArtifactId(),
                                    reason));
                }
                String conflict = conflicts == null ? null : conflicts.get(m);
                if (module != null && (fresh != null || conflict != null)) {
                    module.discard();
                }
                if (fresh != null) {
                    client.disabled.incrementAndGet();
                    LOG.info("[cacheteria] {}:{} ({}): {}", m.getArtifactId(), m.getGoal(), m.getExecutionId(), fresh);
                    runner.run(m);
                    if (goal != null) {
                        goal.result("disabled", fresh);
                    }
                    context = null;
                } else if (active && conflict != null) {
                    client.bypassed.incrementAndGet();
                    runner.run(m);
                    if (goal != null) {
                        goal.result("bypass", conflict);
                    }
                    context = null;
                } else if (!active || !client.enabled(session)) {
                    if (rule == null) {
                        client.unsupported.incrementAndGet();
                    } else {
                        client.disabled.incrementAndGet();
                    }
                    runner.run(m);
                    if (goal != null) {
                        if (rule == null) {
                            goal.result("unsupported", "No cache rule");
                        } else {
                            goal.result("disabled", active ? "Cache disabled or unavailable" : "Optional rule off");
                        }
                    }
                    if (!preservesDependencyContext(m)) {
                        context = null;
                    }
                } else {
                    int waitMillis = rule == Rule.SUREFIRE ? TestLease.waitMillis(session) : 0;
                    ModuleCache group = module != null && module.members().contains(m) ? module : null;
                    if (group != null && group.members().get(0) == m) {
                        context = prepareModule(group, session, mojos);
                    }
                    if (group != null && group.hasHit()) {
                        try {
                            executor.ensureDependenciesAreResolved(m.getMojoDescriptor(), session, context);
                            long publishStart = TRACE ? System.nanoTime() : 0;
                            var hit = group.publish(m);
                            if (TRACE) {
                                LOG.info(
                                        "[cacheteria-trace] {}: publication {} us",
                                        label(session.getCurrentProject(), m),
                                        (System.nanoTime() - publishStart) / 1000);
                            }
                            restored(session, m, hit.response(), hit.request().compilerInputs(), goal, false);
                            continue;
                        } catch (IOException e) {
                            group.fallback(e);
                            context = null;
                        }
                    }
                    context = executeCached(m, rule, session, runner, mojos, context, goal, waitMillis, null, group);
                }
            } finally {
                if (analysis != null) {
                    analysis.record(goal);
                }
            }
        }
    }

    private DependencyContext prepareModule(ModuleCache module, MavenSession session, List<MojoExecution> plan) {
        try {
            DependencyContext dependencies = executor.newDependencyContext(session, plan);
            List<Prepared> requests = new ArrayList<>();
            for (MojoExecution member : module.members()) {
                requests.add(prepare(member, Rule.of(member), session, plan, dependencies, true, false));
            }
            module.lookup(requests);
            return dependencies;
        } catch (Exception e) {
            module.fallback(e);
            return null;
        }
    }

    private static boolean ruleEnabled(Rule rule, MavenSession session) {
        if (rule == Rule.FAILSAFE) {
            return TestPolicy.failsafeEnabled(session);
        }
        if (rule == Rule.QUARKUS) {
            return Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.extended", "false"));
        }
        return !rule.isCheck() || Boolean.parseBoolean(CacheteriaClient.prop(session, "cacheteria.checks", "true"));
    }

    private static boolean preservesDependencyContext(MojoExecution m) {
        return "org.apache.maven.plugins".equals(m.getGroupId()) && "maven-resources-plugin".equals(m.getArtifactId());
    }

    private static String label(MavenProject p, MojoExecution m) {
        return p.getArtifactId()
                + " "
                + m.getArtifactId().replace("maven-", "").replace("-plugin", "")
                + ":"
                + m.getGoal();
    }

    record Prepared(
            String id,
            List<File> outputs,
            String json,
            CompilerInputs compilerInputs,
            CompilerVerification verification,
            Path checkstyle,
            ReplacedJar replacement,
            TestAgents coverage,
            TestReports autoReports,
            String dockerImages) {}

    private static String actionId(MavenProject p, MojoExecution m) {
        return p.getGroupId()
                + ":"
                + p.getArtifactId()
                + ":"
                + m.getArtifactId()
                + ":"
                + m.getGoal()
                + ":"
                + m.getExecutionId();
    }

    private Prepared prepare(
            MojoExecution m,
            Rule rule,
            MavenSession session,
            List<MojoExecution> plan,
            DependencyContext context,
            boolean module,
            boolean verifyCompiler)
            throws Exception {
        MavenProject p = session.getCurrentProject();
        String id = actionId(p, m);
        String base = p.getBasedir().getAbsolutePath();
        List<File> outs;
        CompilerInputs compilerInputs = null;
        ReplacedJar replacement = null;
        TestAgents coverage = null;
        TestReports autoReports = null;
        String dockerImages = null;
        long start = TRACE ? System.nanoTime() : 0;
        rule.checkCacheable(m, session, p, module, verifyCompiler);
        executor.ensureDependenciesAreResolved(m.getMojoDescriptor(), session, context);
        rule.checkDependenciesResolved(m, session, p, client);
        long resolved = TRACE ? System.nanoTime() : 0;
        String jvm = rule.jvmDescription(m, session, p, toolchainManager, mojoScope);
        String plugin = m.getGroupId() + ":" + m.getArtifactId() + ":" + m.getVersion() + ":" + m.getGoal();
        outs = rule.outputs(m, session, p);
        if (module) {
            ModuleCache.checkInputs(m, rule, session, p, outs);
        }
        List<File> sources = rule.sources(m, session, p);
        Path checkstyle = rule == Rule.CHECKSTYLE ? CheckstyleRules.prepare(m, session, p, sources) : null;
        CompilerVerification verification = verifyCompiler ? CompilerVerification.prepare(Path.of(base), outs) : null;
        List<File> outputResources =
                verification == null ? rule.outputResources(m, session, p) : verification.resources();
        List<File> processors = rule.processorClasspath(m, session, p, repoSystem);
        // Maven can leave the descriptor's artifact list empty until the first execution.
        long prepared = TRACE ? System.nanoTime() : 0;
        plugins.getPluginRealm(session, m.getMojoDescriptor().getPluginDescriptor());
        long realm = TRACE ? System.nanoTime() : 0;
        List<File> pluginCp = rule.pluginClasspath(m);
        long artifacts = TRACE ? System.nanoTime() : 0;
        List<File> cp = rule.classpath(m, session, p);
        boolean compileOnlyCp = rule.isCompileOnlyClasspathSafe(m, session);
        long classpath = TRACE ? System.nanoTime() : 0;

        StringBuilder components = new StringBuilder("[");
        components.append(text("resolution", "maven-plan-v3"));
        if (rule.isTestExecution()) {
            autoReports = TestPolicy.appendInputs(components, session, m);
            if (autoReports != null) {
                dockerImages = DockerProbe.images();
                components.append(',').append(text("docker-images-v1", dockerImages));
            }
            TestAgents agents = TestAgents.resolve(m, session, p, plan);
            if (module && (autoReports != null || !agents.jars().isEmpty())) {
                throw new IllegalStateException("test policy requires individual lookup");
            }
            if (agents.coverage() != null) {
                coverage = agents;
                outs = coverage.outputs(Path.of(base), outs.get(0));
                List<String> settings =
                        new ArrayList<>(List.of(coverage.coverage().toString(), coverage.options()));
                if (coverage.numbered()) {
                    settings.add(Integer.toString(coverage.forks()));
                    settings.add(Integer.toString(coverage.slots()));
                }
                components
                        .append(',')
                        .append(text(coverage.numbered() ? "jacoco-forks-v1" : "jacoco-v1", strings(settings)))
                        .append(",{\"kind\":\"ordered\",\"name\":\"jacoco-agent\",\"paths\":")
                        .append(paths(coverage.jars()))
                        .append('}');
            } else if (!agents.jars().isEmpty()) {
                cp = new ArrayList<>(cp);
                cp.addAll(agents.jars());
            }
        }
        if (rule.isCompiler()) {
            compilerInputs = CompilerInputs.resolve(
                    Path.of(ConfigNormalizer.rootDir(session)), Path.of(base), sources, components);
            components
                    .append(',')
                    .append(text(
                            "compiler-status", toModuleRelative(p.getBasedir().toPath(), Rule.compilerStatus(m, p))));
        }
        components.append(',').append(text("plugin", plugin));
        components
                .append(",{\"kind\":\"classpath\",\"name\":\"plugin-classpath\",\"entries\":")
                .append(paths(pluginCp))
                .append('}');
        components.append(',').append(text("jvm", jvm));
        if (rule.hasModuleInfo(sources)) {
            components.append(',').append(text("project-version", String.valueOf(p.getVersion())));
        }
        long configStart = TRACE ? System.nanoTime() : 0;
        components.append(',').append(text("config", ConfigNormalizer.normalize(m, session, p, client)));
        long configEnd = TRACE ? System.nanoTime() : 0;
        if (rule.isCheck()) {
            components
                    .append(',')
                    .append(text("verification", Verification.metadata(rule, m, session, p, client, sources)));
            if (!outs.isEmpty()) {
                components.append(",{\"kind\":\"local\"}");
            }
        }
        if (rule.extended()) {
            if (rule == Rule.BUNDLE || rule == Rule.MODITECT) {
                components
                        .append(',')
                        .append(text(
                                "packaging-runtime-v1",
                                strings(List.of(
                                        System.getProperty("java.runtime.version"),
                                        System.getProperty("java.vendor"),
                                        session.getSystemProperties().getProperty("maven.version", "")))));
            }
            if ((rule == Rule.REPACKAGE && outs.size() == 2) || rule == Rule.MODITECT) {
                replacement =
                        ReplacedJar.prepare(rule, Path.of(base), outs.get(0).toPath());
                String name = rule == Rule.MODITECT ? "moditect-original-v1" : "spring-boot-original-v1";
                components.append(',').append(text(name, replacement.digest()));
            }
            if (rule == Rule.BUNDLE) {
                components.append(',').append(text("bundle-manifest-v1", BundleManifest.metadata(p)));
            }
            components.append(',').append(text("extended", Extended.metadata(rule, session, p, client, sources, cp)));
            if (rule == Rule.FAILSAFE || rule == Rule.QUARKUS) {
                components.append(",{\"kind\":\"local\"}");
            }
        }
        if (rule == Rule.SUREFIRE || rule.isCheck() || rule.extended()) {
            components
                    .append(',')
                    .append(text("user-properties-v3", ConfigNormalizer.normalizeUserProperties(session, p, client)));
        } else if (rule.isJar()) {
            components.append(',').append(text("jar-metadata-v2", rule.jarMetadata(m, session, p)));
        }
        // The same bytes in different roles (e.g. includesFile vs excludesFile) are not equivalent.
        components
                .append(",{\"kind\":")
                .append(q(rule == Rule.BUNDLE ? "tree" : "ordered"))
                .append(",\"name\":\"sources\",\"paths\":")
                .append(paths(sources))
                .append('}');
        if (!outputResources.isEmpty()) {
            List<String> resourcePaths = outputResources.stream()
                    .map(file -> toModuleRelative(p.getBasedir().toPath(), file.toPath()))
                    .toList();
            components
                    .append(',')
                    .append(text("output-resource-paths", strings(resourcePaths)))
                    .append(",{\"kind\":\"ordered\",\"name\":\"output-resources\",\"paths\":")
                    .append(paths(outputResources))
                    .append('}');
        }
        if (!processors.isEmpty()) {
            components
                    .append(",{\"kind\":\"classpath\",\"name\":\"processors\",\"entries\":")
                    .append(paths(processors))
                    .append('}');
        }
        if (rule.extended()) {
            components.append(",{\"kind\":\"ordered\",\"name\":\"binary-inputs\",\"paths\":");
        } else {
            components
                    .append(",{\"kind\":\"classpath\",\"name\":\"classpath\",\"compile_only\":")
                    .append(compileOnlyCp)
                    .append(",\"entries\":");
        }
        components.append(paths(cp)).append("}]");

        String json = "\"id\":"
                + q(id)
                + ",\"base\":"
                + q(base)
                + ",\"outputs\":"
                + paths(outs)
                + ",\"components\":"
                + components;
        if (TRACE) {
            long ready = System.nanoTime();
            LOG.info(
                    "[cacheteria-trace] {}: dependency preparation {} us, lookup inputs {} us",
                    label(p, m),
                    (resolved - start) / 1000,
                    (ready - resolved) / 1000);
            LOG.info(
                    "[cacheteria-trace] plugin {} prepare_us={} realm_us={} artifacts_us={} classpath_us={} config_us={} request_us={}",
                    plugin,
                    (prepared - resolved) / 1000,
                    (realm - prepared) / 1000,
                    (artifacts - realm) / 1000,
                    (classpath - artifacts) / 1000,
                    (configEnd - configStart) / 1000,
                    (ready - configEnd + configStart - classpath) / 1000);
        }
        return new Prepared(
                id,
                outs,
                json,
                compilerInputs,
                verification,
                checkstyle,
                replacement,
                coverage,
                autoReports,
                dockerImages);
    }

    private DependencyContext executeCached(
            MojoExecution m,
            Rule rule,
            MavenSession session,
            MojoExecutionRunner runner,
            List<MojoExecution> plan,
            DependencyContext context,
            BuildAnalysis.Goal goal,
            int waitMillis,
            String expectedKey,
            ModuleCache module)
            throws LifecycleExecutionException {
        MavenProject p = session.getCurrentProject();
        String label = label(p, m);
        String base = p.getBasedir().getAbsolutePath();
        List<File> outs;
        CompilerInputs compilerInputs;
        ReplacedJar replacement;
        TestAgents coverage;
        TestReports autoReports;
        String dockerImages;
        Prepared input;
        Map<Path, FileTime> previousReports = Map.of();
        CacheteriaClient.Response lookup;
        boolean readOnly = "1".equals(System.getenv("CACHETERIA_BENCH_READ_ONLY"));
        boolean probe = waitMillis > 0 && !readOnly;
        CompilerPolicy policy = CompilerPolicy.OFF;
        long lookupStart = rule.isCompiler() ? System.nanoTime() : 0;
        long snapshot;
        try {
            if (rule.isCompiler() && Files.isDirectory(Rule.compilerStatus(m, p))) {
                policy = CompilerPolicy.select(
                        CacheteriaClient.prop(session, "cacheteria.verifyCompilers", "auto"),
                        CacheteriaClient.runDirectory(session.getUserProperties(), session.getSystemProperties()),
                        strings(List.of(base, actionId(p, m), m.getVersion())),
                        readOnly);
            }
            if (context == null) {
                context = executor.newDependencyContext(session, plan);
            }
            input = prepare(m, rule, session, plan, context, false, policy.verify());
            outs = input.outputs();
            compilerInputs = input.compilerInputs();
            replacement = input.replacement();
            coverage = input.coverage();
            autoReports = input.autoReports();
            dockerImages = input.dockerImages();
            String json = "{\"op\":" + q(policy.verify() ? "verify_outputs" : "lookup_staged") + "," + input.json()
                    + (goal == null ? "" : ",\"timing\":true")
                    + (goal != null && goal.captureInputs() ? ",\"diagnostics\":true" : "")
                    + (readOnly || probe || policy.verify() ? ",\"read_only\":true" : "")
                    + (expectedKey == null ? "" : ",\"expected_key\":" + q(expectedKey));
            if (input.verification() != null) {
                var verification = input.verification();
                lookup = client.call("verify_outputs", json + ",\"expected\":" + verification.expectedFiles() + "}");
                if (goal != null && goal.captureInputs()) {
                    goal.lookup(lookup);
                }
                if (!lookup.hit) {
                    throw new IllegalStateException("No matching clean compiler result or outputs differ");
                }
                validateState(rule, lookup.state, compilerInputs);
                verification.verifyTracking(lookup.files, lookup.state, compilerInputs);
                restored(session, m, lookup, compilerInputs, goal, true);
                policy.verified(System.nanoTime() - lookupStart);
                return context;
            }
            try (RestoreStage stage = new RestoreStage()) {
                lookup = client.call("lookup", json + ",\"stage\":" + q(stage.directory.toString()) + "}");
                if (expectedKey != null && !expectedKey.equals(lookup.key)) {
                    throw new IllegalStateException("test inputs changed during wait");
                }
                if (goal != null && goal.captureInputs()) {
                    goal.lookup(lookup);
                }
                if (lookup.hit) {
                    validateState(rule, lookup.state, compilerInputs);
                    if (input.checkstyle() != null) {
                        CheckstyleRules.validateOutputs(
                                input.checkstyle(),
                                stage.directory.resolve(toModuleRelative(
                                        Path.of(base), outs.get(0).toPath().getParent())));
                    }
                    if (replacement != null) {
                        replacement.validateHit(Path.of(base), stage, lookup);
                    }
                    if (rule == Rule.BUNDLE) {
                        BundleManifest.validate(stage.directory.resolve(
                                toModuleRelative(Path.of(base), outs.get(0).toPath())));
                    }
                    if (autoReports != null) {
                        Path reports = stage.directory.resolve(
                                toModuleRelative(Path.of(base), outs.get(0).toPath()));
                        autoReports.validate(reports, Map.of(), rule);
                    }
                    if (coverage != null) {
                        coverage.validate(stage.directory);
                    }
                    long publishStart = TRACE ? System.nanoTime() : 0;
                    if (replacement != null) {
                        replacement.publish(Path.of(base), stage, outs, lookup.files);
                    } else {
                        stage.publish(Path.of(base), outs, lookup.files, rule.isJar() || rule == Rule.BUNDLE);
                    }
                    if (TRACE) {
                        LOG.info(
                                "[cacheteria-trace] {}: publication {} us",
                                label,
                                (System.nanoTime() - publishStart) / 1000);
                    }
                }
            }
            if (lookup.hit) {
                if (rule.extended() && rule != Rule.BUNDLE && autoReports == null && replacement == null) {
                    Extended.validate(rule, p, outs);
                }
                restored(session, m, lookup, compilerInputs, goal, false);
                if (module != null) {
                    module.completed();
                }
                return context;
            }
            if (!readOnly && rule.isJar()) {
                Files.deleteIfExists(outs.get(0).toPath());
            }
            if (!readOnly && !probe && autoReports != null) {
                previousReports = TestReports.snapshot(outs.get(0).toPath());
            }
            snapshot = readOnly || probe
                    ? 0
                    : client.call("snapshot", "{\"op\":\"snapshot\",\"dirs\":" + paths(outs) + "}").snapshot;
        } catch (Exception e) {
            client.bypassed.incrementAndGet();
            LOG.warn("[cacheteria] cache bypassed for {}: {}", label, e.getMessage());
            LOG.debug("[cacheteria] bypass cause", e);
            long mavenStart = System.nanoTime();
            runner.run(m);
            policy.ranMaven(System.nanoTime() - mavenStart);
            if (goal != null) {
                goal.result(
                        "bypass",
                        e instanceof IllegalStateException && e.getMessage() != null
                                ? e.getMessage().split(": ", 2)[0]
                                : "Cache error; see Maven log");
            }
            return null;
        }

        if (probe) {
            // Wait outside the engine transaction. Never catch Maven failures and retry a test.
            TestLease lease;
            try {
                lease = TestLease.acquire(
                        CacheteriaClient.runDirectory(session.getUserProperties(), session.getSystemProperties()),
                        lookup.key,
                        waitMillis);
            } catch (IOException | InterruptedException e) {
                if (e instanceof InterruptedException) {
                    Thread.currentThread().interrupt();
                }
                LOG.warn("[cacheteria] {}: running independently: {}", label, e.getMessage());
                client.bypassed.incrementAndGet();
                runner.run(m);
                if (goal != null) {
                    goal.result("bypass", "Test lease unavailable");
                }
                return null;
            }
            try (lease) {
                return executeCached(m, rule, session, runner, plan, null, goal, 0, lookup.key, null);
            }
        }
        if (readOnly) {
            runner.run(m);
            client.disabled.incrementAndGet();
            LOG.info("[cacheteria] {}: executed, store disabled (benchmark)", label);
            if (goal != null) {
                goal.result("disabled", "Benchmark miss: store disabled");
            }
            return null;
        }
        File artifactBefore = p.getArtifact() != null ? p.getArtifact().getFile() : null;
        int attachedBefore = p.getAttachedArtifacts().size();
        Set<String> compileRootsBefore = new LinkedHashSet<>(p.getCompileSourceRoots());
        Set<String> testRootsBefore = new LinkedHashSet<>(p.getTestCompileSourceRoots());

        long start = System.nanoTime();
        runner.run(m); // a failing mojo throws here, so failures are never cached
        long execution = System.nanoTime() - start;
        if (goal != null) {
            goal.result("unsaved", "Could not store outputs; see Maven log");
        }
        client.misses.incrementAndGet();
        if (rule.isJar() && !outs.get(0).isFile()) {
            LOG.warn("[cacheteria] could not store {}: expected archive was not created", label);
            return null;
        }
        try {
            if (input.checkstyle() != null) {
                CheckstyleRules.validateOutputs(
                        input.checkstyle(), outs.get(0).toPath().getParent());
            }
            if (coverage != null) {
                coverage.validate(Path.of(base));
            }
            if (autoReports != null) {
                autoReports.validate(outs.get(0).toPath(), previousReports, rule);
                if (!DockerProbe.images().equals(dockerImages)) {
                    throw new IllegalStateException("Testcontainers auto mode - Docker images changed during tests");
                }
            } else if (rule.extended() && rule != Rule.MODITECT) {
                Extended.validate(rule, p, outs);
            }
            List<String> state =
                    captureProjectState(rule, p, artifactBefore, attachedBefore, compileRootsBefore, testRootsBefore);
            if (compilerInputs != null) {
                Path inputs = Rule.compilerStatus(m, p).resolve("inputFiles.lst");
                if ((!Files.isRegularFile(inputs) || !outs.get(2).isFile())
                        && outs.get(0).isDirectory()) {
                    try (var files = Files.walk(outs.get(0).toPath())) {
                        if (files.anyMatch(path -> path.toString().endsWith(".class"))) {
                            throw new IOException("compiler did not produce incremental tracking files");
                        }
                    }
                }
                if (!Files.notExists(inputs)) {
                    for (String source : Files.readAllLines(inputs)) {
                        state.add(compilerInputs.capture(Path.of(source)));
                    }
                }
            }
            if (replacement != null) {
                replacement.validate(Path.of(base));
                if (!state.isEmpty() || !outs.get(0).equals(p.getArtifact().getFile())) {
                    throw new IllegalStateException("Unexpected replacement JAR project state");
                }
                state.add(replacement.artifactState());
            } else if ((rule == Rule.SHADE || rule == Rule.REPACKAGE)
                    && (state.size() != 1
                            || !state.get(0).startsWith("attached|jar|")
                            || !state.get(0)
                                    .endsWith(":"
                                            + toModuleRelative(
                                                    p.getBasedir().toPath(),
                                                    outs.get(0).toPath())))) {
                throw new IllegalStateException("unexpected classified archive state");
            }
            CacheteriaClient.Response saved = client.call(
                    "save",
                    "{\"op\":\"save\",\"id\":"
                            + q(input.id())
                            + ",\"key\":"
                            + q(lookup.key)
                            + ",\"base\":"
                            + q(base)
                            + ",\"snapshot\":"
                            + snapshot
                            + ",\"execution_ns\":"
                            + execution
                            + ",\"state\":"
                            + strings(state)
                            + "}");
            String why = lookup.first ? "first build" : "changed: " + describe(lookup.changed);
            if (goal != null) {
                goal.stored(why, execution);
            }
            LOG.info("[cacheteria] MISS {} ({}) -> stored {} files", label, why, saved.stored);
            if (module != null) {
                module.completed();
            }
        } catch (Exception e) {
            if (goal != null
                    && e instanceof IllegalStateException
                    && e.getMessage() != null
                    && e.getMessage().startsWith("Testcontainers auto mode")) {
                goal.result("unsaved", e.getMessage());
            }
            LOG.warn("[cacheteria] could not store {}: {}", label, e.getMessage());
        }
        return null;
    }

    private void restored(
            MavenSession session,
            MojoExecution m,
            CacheteriaClient.Response lookup,
            CompilerInputs compilerInputs,
            BuildAnalysis.Goal goal,
            boolean verified)
            throws IOException {
        MavenProject p = session.getCurrentProject();
        catapult.fire(ExecutionEvent.Type.MojoStarted, session, m);
        replayProjectState(p, m, lookup.state, projectHelper, compilerInputs, verified);
        catapult.fire(ExecutionEvent.Type.MojoSucceeded, session, m);
        client.hits.incrementAndGet();
        if (verified) {
            LOG.info("[cacheteria] HIT  {} (verified in place)", label(p, m));
            if (goal != null) {
                goal.result("hit", "Compiler outputs verified in place");
            }
            return;
        }
        client.restoredFiles.addAndGet(lookup.files);
        LOG.info("[cacheteria] HIT  {} ({} files restored)", label(p, m), lookup.files);
        if (goal != null) {
            goal.restored(lookup.files, lookup.executionNanos);
        }
    }

    private static List<String> captureProjectState(
            Rule rule,
            MavenProject p,
            File artifactBefore,
            int attachedBefore,
            Set<String> compileRootsBefore,
            Set<String> testRootsBefore) {
        Path basedir = p.getBasedir().toPath().toAbsolutePath().normalize();
        List<String> state = new ArrayList<>();
        File artifactAfter = p.getArtifact() != null ? p.getArtifact().getFile() : null;
        if (artifactAfter != null) {
            if (artifactAfter.isDirectory() && (!artifactAfter.equals(artifactBefore) || rule == Rule.COMPILE)) {
                state.add("artifact:" + toModuleRelative(basedir, artifactAfter.toPath()));
            } else if (artifactAfter.isFile() && !artifactAfter.equals(artifactBefore)) {
                state.add("artifact_file:" + toModuleRelative(basedir, artifactAfter.toPath()));
            }
        }
        List<Artifact> attached = p.getAttachedArtifacts();
        for (int i = attachedBefore; i < attached.size(); i++) {
            Artifact att = attached.get(i);
            if (att.getFile() != null) {
                String type = Objects.toString(att.getType(), "jar");
                String classifier = Objects.toString(att.getClassifier(), "");
                state.add("attached|"
                        + type
                        + "|"
                        + classifier
                        + ":"
                        + toModuleRelative(basedir, att.getFile().toPath()));
            }
        }
        for (String root : p.getCompileSourceRoots()) {
            if (!compileRootsBefore.contains(root)) {
                state.add("compile_root:" + toModuleRelative(basedir, Path.of(root)));
            }
        }
        for (String root : p.getTestCompileSourceRoots()) {
            if (!testRootsBefore.contains(root)) {
                state.add("test_root:" + toModuleRelative(basedir, Path.of(root)));
            }
        }
        return state;
    }

    private static String toModuleRelative(Path basedir, Path target) {
        Path norm = target.toAbsolutePath().normalize();
        if (!norm.startsWith(basedir) || norm.equals(basedir)) {
            throw new IllegalStateException("project state path outside module basedir: " + norm);
        }
        return basedir.relativize(norm).toString().replace('\\', '/');
    }

    static void validateState(Rule rule, List<String> state, CompilerInputs compilerInputs) throws IOException {
        for (String entry : state) {
            int sep = entry.indexOf(':');
            if (sep <= 0 || sep == entry.length() - 1) {
                throw new IOException("invalid Maven state entry");
            }
            String kind = entry.substring(0, sep);
            Path path = Path.of(entry.substring(sep + 1));
            if (path.getRoot() != null
                    || !path.equals(path.normalize())
                    || path.startsWith("..")
                    || !(kind.equals("artifact")
                            || kind.equals("artifact_file")
                            || kind.matches("attached\\|[^|]+\\|[^|]*")
                            || kind.equals("compile_root")
                            || kind.equals("test_root")
                            || (rule.isCompiler()
                                    && (kind.equals("compiler_input") || kind.equals("compiler_sibling"))))) {
                throw new IOException("unsupported Maven state entry");
            }
            if (kind.equals("compiler_sibling")) {
                compilerInputs.replay(entry.substring(sep + 1));
            }
        }
    }

    private static void replayProjectState(
            MavenProject p,
            MojoExecution m,
            List<String> state,
            MavenProjectHelper projectHelper,
            CompilerInputs compilerInputs,
            boolean verified)
            throws IOException {
        File basedir = p.getBasedir();
        List<String> inputs = new ArrayList<>();
        for (String entry : state) {
            int sep = entry.indexOf(':');
            String kind = entry.substring(0, sep);
            File target = new File(basedir, entry.substring(sep + 1));
            if ("compiler_input".equals(kind)) {
                inputs.add(target.getAbsolutePath());
            } else if ("compiler_sibling".equals(kind)) {
                inputs.add(compilerInputs.replay(entry.substring(sep + 1)));
            } else if ("artifact".equals(kind)) {
                target.mkdirs();
                if (p.getArtifact() != null) {
                    p.getArtifact().setFile(target);
                }
            } else if ("artifact_file".equals(kind)) {
                if (target.isFile() && p.getArtifact() != null) {
                    p.getArtifact().setFile(target);
                }
            } else if (kind.startsWith("attached|")) {
                String[] parts = kind.split("\\|", -1);
                if (parts.length == 3 && target.isFile()) {
                    String type = parts[1];
                    String classifier = parts[2].isEmpty() ? null : parts[2];
                    projectHelper.attachArtifact(p, type, classifier, target);
                }
            } else if ("compile_root".equals(kind)) {
                target.mkdirs();
                String abs = target.getAbsolutePath();
                if (!p.getCompileSourceRoots().contains(abs)) {
                    p.addCompileSourceRoot(abs);
                }
            } else if ("test_root".equals(kind)) {
                target.mkdirs();
                String abs = target.getAbsolutePath();
                if (!p.getTestCompileSourceRoots().contains(abs)) {
                    p.addTestCompileSourceRoot(abs);
                }
            }
        }
        if (!verified && !inputs.isEmpty()) {
            // Maven tracks absolute input names, whereas createdFiles.lst is already output-relative.
            Path status = Files.createDirectories(Rule.compilerStatus(m, p));
            Path tmp = Files.createTempFile(status, "inputFiles", ".tmp");
            try {
                Files.write(tmp, inputs);
                Files.move(tmp, status.resolve("inputFiles.lst"), StandardCopyOption.ATOMIC_MOVE);
            } finally {
                Files.deleteIfExists(tmp);
            }
        }
        if (m.getLifecyclePhase() != null) {
            p.addLifecyclePhase(m.getLifecyclePhase());
        }
    }

    /** Prefer "classpath > core-1.0.jar" over the less specific "classpath". */
    static String describe(List<String> changed) {
        List<String> specific = changed.stream()
                .filter(c -> c.contains(" > ") || changed.stream().noneMatch(d -> d.startsWith(c + " > ")))
                .toList();
        int max = 4;
        String s = String.join(", ", specific.subList(0, Math.min(max, specific.size())));
        return specific.size() > max ? s + ", +" + (specific.size() - max) + " more" : s;
    }

    static String text(String name, String value) {
        return "{\"kind\":\"text\",\"name\":" + q(name) + ",\"value\":" + q(value) + "}";
    }
}
