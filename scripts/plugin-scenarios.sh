#!/usr/bin/env bash
# Exercise default and opt-in rules with real plugins, not synthetic mojo descriptors.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/cacheteria-plugins.XXXXXX")
echo "Plugin workspace: $work"
export CACHETERIA_DIR="$work/store" CACHETERIA_BIN="$root/engine/target/release/cacheteria"
ext="$root/maven-extension/target/cacheteria-maven-extension-0.1.0.jar"
run() {
  "${MVN:-mvn}" -B -ntp "-Dmaven.ext.class.path=$ext" -Dcacheteria.repo=false "$@"
}
# Mark each project root before Maven 4 can create .mvn and change the next build's session properties.
mkdir -p "$work/bundle/.mvn" "$work/bundle/src/main/java/demo"
cd "$work/bundle"
cat > pom.xml <<'EOF'
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>demo</groupId><artifactId>bundle</artifactId><version>1</version>
  <properties><maven.compiler.release>17</maven.compiler.release>
    <project.build.outputTimestamp>2026-01-01T00:00:00Z</project.build.outputTimestamp></properties>
  <build><plugins>
    <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
    <plugin><groupId>org.apache.felix</groupId><artifactId>maven-bundle-plugin</artifactId><version>6.2.0</version>
      <executions><execution><phase>process-classes</phase><goals><goal>manifest</goal></goals></execution></executions>
    </plugin>
    <plugin><artifactId>maven-jar-plugin</artifactId><version>3.5.1</version>
      <configuration><archive><manifestFile>${project.build.outputDirectory}/META-INF/MANIFEST.MF</manifestFile></archive></configuration>
    </plugin>
  </plugins></build>
  <profiles><profile><id>jpms</id><build><plugins>
    <plugin><groupId>org.moditect</groupId><artifactId>moditect-maven-plugin</artifactId><version>1.3.0.Final</version>
      <executions><execution><phase>package</phase><goals><goal>add-module-info</goal></goals></execution></executions>
      <configuration><overwriteExistingFiles>true</overwriteExistingFiles>
        <module><moduleInfo><exports>*;</exports></moduleInfo></module>
        <jdepsExtraArgs><arg>--multi-release=9</arg></jdepsExtraArgs>
      </configuration>
    </plugin>
  </plugins></build></profile></profiles>
</project>
EOF
echo 'package demo; public class Example { public java.util.List<String> names; }' > src/main/java/demo/Example.java
(
  export CACHETERIA_CAPTURE_INPUTS=1
  run -Dcacheteria.analyze=true clean package > first.log 2>&1
  cp target/cacheteria-analysis.json "$work/first.json"
  cp target/classes/demo/Example.class "$work/first.class"
  run -Dcacheteria.analyze=true package > second.log 2>&1
  cmp target/classes/demo/Example.class "$work/first.class"
  "$CACHETERIA_BIN" analyze --compare "$work/first.json" --json > "$work/changes.json"
  python3 - "$work/changes.json" <<'PY'
import json, sys
rows = json.load(open(sys.argv[1]))["goals"]
jar = next(row for row in rows if row["goal"] == "jar:jar")
assert any("MANIFEST.MF (observed during bundle:manifest)" in s for s in jar["changes"]), jar
PY
  mkdir -p src/main/resources
  echo 'revision=2' > src/main/resources/git.properties
  CACHETERIA_BENCH_READ_ONLY=1 run -Dcacheteria.analyze=true clean package > no-store.log 2>&1
  grep -Fq 'executed, store disabled' no-store.log
  run -Dcacheteria.analyze=true clean package > changed.log 2>&1
  grep -Fq 'MISS bundle jar:jar' changed.log
  unzip -p target/bundle-1.jar git.properties | grep -Fx 'revision=2'
  "$CACHETERIA_BIN" analyze --compare "$work/first.json" > "$work/changes.txt"
  grep -Fq 'generated git.properties' "$work/changes.txt"
)

run clean package -Pjpms > jpms.log 2>&1
cp target/bundle-1.jar "$work/modular.jar"
cp target/classes/META-INF/MANIFEST.MF "$work/manifest"
run clean package -Pjpms > jpms-warm.log 2>&1
grep -Fq 'HIT  bundle bundle:manifest' jpms-warm.log
grep -Fq 'HIT  bundle moditect:add-module-info' jpms-warm.log
if grep -Fq 'MODULE HIT bundle' jpms-warm.log; then exit 1; fi
cmp "$work/manifest" target/classes/META-INF/MANIFEST.MF
cmp "$work/modular.jar" target/bundle-1.jar
cmp target/modules/bundle-1.jar target/bundle-1.jar
test -s target/moditect/generated-sources/bundle/module-info.java
unzip -p target/bundle-1.jar module-info.class > "$work/descriptor"
test -s "$work/descriptor"
echo 'package demo; public class Example { public java.sql.Connection c; }' > src/main/java/demo/Example.java
run clean package -Pjpms > jpms-edit.log 2>&1
grep -Fq 'MISS bundle bundle:manifest' jpms-edit.log
grep -Fq 'MISS bundle moditect:add-module-info' jpms-edit.log
grep -Fq 'java.sql' target/moditect/generated-sources/bundle/module-info.java
run clean package -Pjpms -Dmoditect.jvmVersion=9 > versioned.log 2>&1
grep -Fq 'cache bypassed for bundle moditect:add-module-info' versioned.log
unzip -p target/bundle-1.jar META-INF/versions/9/module-info.class > "$work/versioned"
test -s "$work/versioned"
run clean process-classes -DsupportIncrementalBuild=true > incremental.log 2>&1
grep -Fq 'unsupported bundle option: supportIncrementalBuild' incremental.log

mkdir -p "$work/custom/.mvn" "$work/custom/module/src/main/java/demo"
cd "$work/custom"
cat > pom.xml <<'EOF'
<project>
  <modelVersion>4.0.0</modelVersion><groupId>demo</groupId><artifactId>custom</artifactId><version>1</version>
  <properties><maven.compiler.release>17</maven.compiler.release></properties>
  <packaging>pom</packaging><modules><module>module</module></modules>
  <build><plugins><plugin><artifactId>maven-checkstyle-plugin</artifactId><version>3.4.0</version>
    <dependencies><dependency><groupId>com.puppycrawl.tools</groupId><artifactId>checkstyle</artifactId><version>9.3</version></dependency></dependencies>
    <executions><execution><phase>validate</phase><goals><goal>check</goal></goals>
      <configuration><configLocation>rules.xml</configLocation></configuration>
    </execution></executions>
  </plugin></plugins></build>
</project>
EOF
cat > module/pom.xml <<'EOF'
<project><modelVersion>4.0.0</modelVersion>
  <parent><groupId>demo</groupId><artifactId>custom</artifactId><version>1</version></parent>
  <artifactId>library</artifactId>
</project>
EOF
cat > rules.xml <<'EOF'
<?xml version="1.0"?>
<!DOCTYPE module PUBLIC "-//Puppy Crawl//DTD Check Configuration 1.3//EN" "https://checkstyle.org/dtds/configuration_1_3.dtd">
<module name="Checker"><module name="LineLength"><property name="max" value="100"/></module></module>
EOF
printf 'package demo;\npublic class Example {}\n' > module/src/main/java/demo/Example.java
run -pl module clean package > first.log 2>&1
cp module/target/checkstyle-result.xml result.xml
run -pl module clean package > warm.log 2>&1
grep -Fq 'HIT  library checkstyle:check' warm.log
grep -Fq 'MODULE HIT library (4 goals)' warm.log
cmp rules.xml module/target/checkstyle-checker.xml
cmp result.xml module/target/checkstyle-result.xml
sed -i.bak 's/value="100"/value="10"/' rules.xml
for i in 1 2; do
  if run -pl module clean validate > violation.log 2>&1; then exit 1; fi
  grep -Fq 'LineLength' violation.log
done
mv rules.xml.bak rules.xml
printf '// %120s\n' x >> module/src/main/java/demo/Example.java
if run -pl module clean validate > source-edit.log 2>&1; then exit 1; fi
grep -Fq 'LineLength' source-edit.log

mkdir -p "$work/checks/.mvn" "$work/checks/src/main/java/demo"
cd "$work/checks"
cat > pom.xml <<'EOF'
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>demo</groupId><artifactId>checks</artifactId><version>1</version>
  <properties><maven.compiler.source>17</maven.compiler.source><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
  <build><plugins>
    <plugin><groupId>com.diffplug.spotless</groupId><artifactId>spotless-maven-plugin</artifactId><version>3.12.0</version>
      <configuration><lineEndings>UNIX</lineEndings><java><trimTrailingWhitespace/><endWithNewline/></java></configuration></plugin>
    <plugin><artifactId>maven-enforcer-plugin</artifactId><version>3.6.3</version>
      <configuration><rules><requireJavaVersion><version>[17,)</version></requireJavaVersion></rules></configuration></plugin>
    <plugin><artifactId>maven-checkstyle-plugin</artifactId><version>3.6.0</version>
      <configuration><configLocation>google_checks.xml</configLocation></configuration></plugin>
    <plugin><artifactId>maven-pmd-plugin</artifactId><version>3.28.0</version>
      <configuration><skipPmdError>false</skipPmdError></configuration></plugin>
  </plugins></build>
</project>
EOF
printf 'package demo;\n\n/** Example. */\npublic class Example {}\n' > src/main/java/demo/Example.java
checks=(clean enforcer:enforce spotless:check checkstyle:check pmd:check)
run "${checks[@]}" > cold.log 2>&1
cp target/checkstyle-result.xml "$work/checkstyle.xml"
cp target/pmd.xml "$work/pmd.xml"
run "${checks[@]}" > warm.log 2>&1
grep -F '[cacheteria] 4 hits, 0 misses' warm.log
cmp target/checkstyle-result.xml "$work/checkstyle.xml"
cmp target/pmd.xml "$work/pmd.xml"
test -s target/reports/pmd.html
test -s target/spotless-index
test -s target/checkstyle-checker.xml
run "${checks[@]}" -Dcacheteria.checks=false > disabled.log 2>&1
if grep -F '[cacheteria]' disabled.log | grep -F 'checks '; then exit 1; fi
test -s target/checkstyle-result.xml
test -s target/pmd.xml
sed -i.bak 's/\[17,)/[999,)/' pom.xml
if run "${checks[@]}" > version.log 2>&1; then exit 1; fi
grep -q 'RequireJavaVersion' version.log
mv pom.xml.bak pom.xml
printf '// invalid trailing whitespace   \n' >> src/main/java/demo/Example.java
if run "${checks[@]}" > failure.log 2>&1; then exit 1; fi
grep -q 'format violations' failure.log

mkdir -p "$work/mixed/.mvn" "$work/mixed/src/main/java/demo" "$work/mixed/src/test/java/demo"
cd "$work/mixed"
cat > pom.xml <<'EOF'
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>demo</groupId><artifactId>mixed</artifactId><version>1</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.outputTimestamp>2026-01-01T00:00:00Z</project.build.outputTimestamp>
    <kotlin.compiler.daemon>false</kotlin.compiler.daemon>
  </properties>
  <dependencies>
    <dependency><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-stdlib</artifactId><version>2.2.20</version></dependency>
    <dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.4</version><scope>test</scope></dependency>
  </dependencies>
  <build><plugins>
    <plugin><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-maven-plugin</artifactId><version>2.2.20</version>
      <executions>
        <execution><id>k</id><phase>process-sources</phase><goals><goal>compile</goal></goals></execution>
        <execution><id>kt</id><phase>process-test-sources</phase><goals><goal>test-compile</goal></goals></execution>
      </executions>
    </plugin>
    <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
    <plugin><artifactId>maven-jar-plugin</artifactId><version>3.4.2</version></plugin>
    <plugin><artifactId>maven-shade-plugin</artifactId><version>3.6.2</version>
      <configuration><shadedArtifactAttached>true</shadedArtifactAttached><createDependencyReducedPom>false</createDependencyReducedPom></configuration>
      <executions><execution><goals><goal>shade</goal></goals></execution></executions></plugin>
    <plugin><groupId>org.springframework.boot</groupId><artifactId>spring-boot-maven-plugin</artifactId><version>3.5.13</version>
      <configuration><classifier>boot</classifier><mainClass>demo.Main</mainClass></configuration>
      <executions><execution><goals><goal>repackage</goal></goals></execution></executions></plugin>
    <plugin><groupId>org.jacoco</groupId><artifactId>jacoco-maven-plugin</artifactId><version>0.8.16</version>
      <executions><execution><goals><goal>prepare-agent-integration</goal></goals></execution></executions></plugin>
    <plugin><artifactId>maven-failsafe-plugin</artifactId><version>3.6.1</version>
      <configuration><argLine>@{argLine}</argLine></configuration>
      <executions><execution><goals><goal>integration-test</goal><goal>verify</goal></goals></execution></executions></plugin>
  </plugins></build>
</project>
EOF
printf 'package demo\nclass K { fun n() = 7 }\n' > src/main/java/demo/K.kt
printf 'package demo\nclass Expected { fun n() = 7 }\n' > src/test/java/demo/Expected.kt
printf 'package demo; public class Main { public static void main(String[] args) { System.out.println(new K().n()); } }\n' > src/main/java/demo/Main.java
printf 'package demo; class MainIT { @org.junit.jupiter.api.Test void check() { org.junit.jupiter.api.Assertions.assertEquals(new Expected().n(), new K().n()); } }\n' > src/test/java/demo/MainIT.java
run clean verify > default-cold.log 2>&1
cp -R target/classes "$work/main-classes"
cp -R target/test-classes "$work/test-classes"
cp target/mixed-1-boot.jar target/mixed-1-shaded.jar "$work/"
run clean verify > default-warm.log 2>&1
for goal in kotlin:compile kotlin:test-compile compiler:compile compiler:testCompile shade:shade spring-boot:repackage; do
  grep -F "[cacheteria] HIT  mixed $goal " default-warm.log
done
diff -r "$work/main-classes" target/classes
diff -r "$work/test-classes" target/test-classes
cmp "$work/mixed-1-boot.jar" target/mixed-1-boot.jar
cmp "$work/mixed-1-shaded.jar" target/mixed-1-shaded.jar
test "$(java -jar target/mixed-1-boot.jar)" = 7
if grep -E '\[cacheteria\].*mixed failsafe:integration-test' default-warm.log; then exit 1; fi
test -s target/failsafe-reports/failsafe-summary.xml
test -s target/jacoco-it.exec

mixed=(clean verify -Dcacheteria.extended=true)
run "${mixed[@]}" > cold.log 2>&1
test -s target/jacoco-it.exec
cp target/failsafe-reports/failsafe-summary.xml target/jacoco-it.exec "$work/"
run "${mixed[@]}" > warm.log 2>&1
grep -F '[cacheteria] HIT  mixed failsafe:integration-test' warm.log
cmp "$work/failsafe-summary.xml" target/failsafe-reports/failsafe-summary.xml
cmp "$work/jacoco-it.exec" target/jacoco-it.exec
run "${mixed[@]}" -Dcacheteria.tests=false > fresh.log 2>&1
grep -F 'failsafe-plugin:integration-test (default): Test result caching disabled' fresh.log
grep -Fq 'Running demo.MainIT' fresh.log
grep -F 'Tests run: 1, Failures: 0, Errors: 0' fresh.log
grep -F '[cacheteria] HIT  mixed compiler:testCompile' fresh.log
grep -Fq '[cacheteria] HIT  mixed kotlin:test-compile' fresh.log
grep -Fq '[cacheteria] HIT  mixed spring-boot:repackage' fresh.log
if grep -E '\[cacheteria\].*mixed failsafe:integration-test' fresh.log; then exit 1; fi
test -s target/jacoco-it.exec
printf 'package demo\nclass K { fun n() = 8 }\n' > src/main/java/demo/K.kt
for attempt in 1 2; do
  if run "${mixed[@]}" > "fail-$attempt.log" 2>&1; then exit 1; fi
  grep -Fq 'expected: <7> but was: <8>' "fail-$attempt.log"
  grep -Fq 'could not store mixed failsafe:integration-test' "fail-$attempt.log"
  test "$(java -jar target/mixed-1-boot.jar)" = 8
done

sed -i.bak 's|<classifier>boot</classifier>||' pom.xml
boot=(clean package "-Dmaven.repo.local=$work/boot-m2" "-Dmaven.repo.local.tail=$HOME/.m2/repository")
run "${boot[@]}" -Dcacheteria.enabled=false > plain.log 2>&1
cp target/mixed-1.jar target/mixed-1.jar.original "$work/"
run "${boot[@]}" > replace-cold.log 2>&1
run "${boot[@]}" org.apache.maven.plugins:maven-install-plugin:3.2.0:install > replace-warm.log 2>&1
grep -Fq 'HIT  mixed spring-boot:repackage' replace-warm.log
cmp "$work/mixed-1.jar" target/mixed-1.jar
cmp "$work/mixed-1.jar" "$work/boot-m2/demo/mixed/1/mixed-1.jar"
cmp "$work/mixed-1.jar.original" target/mixed-1.jar.original
test "$(java -jar target/mixed-1.jar)" = 8
printf 'package demo\nclass K { fun n() = 9 }\n' > src/main/java/demo/K.kt
run "${boot[@]}" > replace-edit.log 2>&1
grep -Fq 'MISS mixed spring-boot:repackage' replace-edit.log
test "$(java -jar target/mixed-1.jar)" = 9

sed -i.bak -e 's/<shadedArtifactAttached>true/<shadedArtifactAttached>false/' -e 's|<mainClass>demo.Main</mainClass>|<mainClass>demo.Main</mainClass><attach>false</attach>|' pom.xml
run clean package > replace.log 2>&1
grep -F 'cache bypassed for mixed shade:shade' replace.log
grep -F 'cache bypassed for mixed spring-boot:repackage' replace.log
test "$(java -jar target/mixed-1.jar)" = 9

mkdir -p "$work/quarkus/.mvn" "$work/quarkus/src/main/java/demo" "$work/quarkus/deployment"
cd "$work/quarkus"
cat > pom.xml <<'EOF'
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>demo</groupId><artifactId>fast</artifactId><version>1</version>
  <properties><maven.compiler.release>17</maven.compiler.release></properties>
  <dependencyManagement><dependencies>
    <dependency><groupId>io.quarkus.platform</groupId><artifactId>quarkus-bom</artifactId><version>3.33.3.1</version><type>pom</type><scope>import</scope></dependency>
  </dependencies></dependencyManagement>
  <dependencies><dependency><groupId>io.quarkus</groupId><artifactId>quarkus-arc</artifactId></dependency></dependencies>
  <build><plugins>
    <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
    <plugin><artifactId>maven-jar-plugin</artifactId><version>3.4.2</version></plugin>
    <plugin><groupId>io.quarkus.platform</groupId><artifactId>quarkus-maven-plugin</artifactId><version>3.33.3.1</version>
      <extensions>true</extensions><executions><execution><goals><goal>build</goal></goals></execution></executions></plugin>
  </plugins></build>
</project>
EOF
printf 'package demo; public class Example {}\n' > src/main/java/demo/Example.java
printf 'io.quarkus.platform:quarkus-bom:3.33.3.1\n' > deployment/platform.lock
fast=(clean package -Dquarkus.package.jar.type=fast-jar -Dcacheteria.quarkusInputs=deployment)
run "${fast[@]}" > default.log 2>&1
if grep -E '\[cacheteria\].*fast quarkus:build' default.log; then exit 1; fi
test -s target/quarkus-app/quarkus-run.jar
fast+=(-Dcacheteria.extended=true)
run "${fast[@]}" > cold.log 2>&1
cp -R target/quarkus-app "$work/original-app"
run "${fast[@]}" > warm.log 2>&1
grep -F '[cacheteria] HIT  fast quarkus:build' warm.log
diff -r "$work/original-app" target/quarkus-app
printf 'changed\n' >> deployment/platform.lock
run "${fast[@]}" > changed.log 2>&1
grep -F '[cacheteria] MISS fast quarkus:build' changed.log
