#!/usr/bin/env bash
# Correctness + benchmark scenarios for cacheteria on a generated 6-module Maven project.
# Usage: scripts/scenarios.sh [parent-dir]
# Set MVN=/path/to/mvn to test another Maven version (e.g. 4.x).
# Requires: cacheteria release binary built, extension installed in ~/.m2 (mvn install).
set -euo pipefail

HERE=$(cd "$(dirname "$0")/.." && pwd)
PARENT=${1:-${TMPDIR:-/tmp}}
mkdir -p "$PARENT"
WORK=$(mktemp -d "$PARENT/cacheteria-scenarios.XXXXXX")
echo "Scenario workspace: $WORK"
export CACHETERIA_BIN=${CACHETERIA_BIN:-$HERE/engine/target/release/cacheteria}
export CACHETERIA_DIR=$WORK/cache
export CACHETERIA_REPO=true
MODULES="core util api service web app"
TOTAL=24 # 6 modules x (compile, testCompile, surefire:test, jar:jar)
ALMOST=$((TOTAL - 1))
FAILED=0

generate() {
  local p=$1 prev=""
  mkdir -p "$p/.mvn"
  cat > "$p/.mvn/extensions.xml" <<'EOF'
<extensions><extension><groupId>com.julien-dubois.cacheteria</groupId><artifactId>cacheteria-maven-extension</artifactId><version>0.1.0</version></extension></extensions>
EOF
  cat > "$p/pom.xml" <<EOF
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>demo</groupId><artifactId>parent</artifactId><version>1.0-SNAPSHOT</version><packaging>pom</packaging>
  <properties><maven.compiler.release>21</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding><junit.version>5.11.4</junit.version></properties>
  <modules>$(for m in $MODULES; do echo "<module>$m</module>"; done)</modules>
  <dependencyManagement><dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>\${junit.version}</version><scope>test</scope></dependency></dependencies></dependencyManagement>
  <build><pluginManagement><plugins>
    <plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.2</version></plugin>
    <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
    <plugin><artifactId>maven-jar-plugin</artifactId><version>3.4.2</version></plugin>
    <plugin><artifactId>maven-resources-plugin</artifactId><version>3.3.1</version></plugin>
  </plugins></pluginManagement></build>
  <profiles>
    <profile>
      <id>sibling</id>
      <build><plugins><plugin>
        <groupId>org.codehaus.mojo</groupId><artifactId>build-helper-maven-plugin</artifactId><version>3.9.0</version>
        <executions><execution><id>shared-tests</id><phase>generate-test-sources</phase>
          <goals><goal>add-test-source</goal></goals>
          <configuration><sources><source>\${project.basedir}/../shared/src</source></sources></configuration>
        </execution></executions>
      </plugin></plugins></build>
    </profile>
    <profile>
      <id>compiler-dependency</id>
      <build><plugins><plugin>
        <artifactId>maven-compiler-plugin</artifactId>
        <dependencies><dependency>
          <groupId>org.junit.platform</groupId><artifactId>junit-platform-commons</artifactId><version>1.11.4</version>
        </dependency></dependencies>
      </plugin></plugins></build>
    </profile>
    <profile>
      <id>file-manifest</id>
      <build><plugins><plugin>
        <artifactId>maven-jar-plugin</artifactId>
        <configuration><archive><manifestFile>\${project.basedir}/custom.mf</manifestFile></archive></configuration>
      </plugin></plugins></build>
    </profile>
    <profile>
      <id>literal-manifest</id>
      <build><plugins><plugin>
        <artifactId>maven-jar-plugin</artifactId>
        <configuration><archive><manifestEntries><Build-Root>\${project.basedir}</Build-Root></manifestEntries></archive></configuration>
      </plugin></plugins></build>
    </profile>
    <profile>
      <id>coverage</id>
      <build><plugins>
        <plugin>
          <groupId>org.jacoco</groupId><artifactId>jacoco-maven-plugin</artifactId><version>0.8.16</version>
          <executions><execution><goals><goal>prepare-agent</goal><goal>report</goal></goals></execution></executions>
        </plugin>
        <plugin><artifactId>maven-surefire-plugin</artifactId><configuration><argLine>@{argLine}</argLine></configuration></plugin>
      </plugins></build>
    </profile>
    <profile>
      <id>fork-coverage</id>
      <build><plugins>
        <plugin>
          <groupId>org.jacoco</groupId><artifactId>jacoco-maven-plugin</artifactId><version>0.8.16</version>
          <executions>
            <execution><id>agent</id><goals><goal>prepare-agent</goal></goals>
              <configuration><destFile>\${project.build.directory}/jacoco-\${surefire.forkNumber}.exec</destFile><append>true</append></configuration>
            </execution>
            <execution><id>merge</id><phase>verify</phase><goals><goal>merge</goal></goals>
              <configuration><fileSets><fileSet><directory>\${project.build.directory}</directory>
                <includes><include>jacoco-*.exec</include></includes></fileSet></fileSets></configuration>
            </execution>
            <execution><id>report</id><goals><goal>report</goal></goals></execution>
          </executions>
        </plugin>
        <plugin><artifactId>maven-surefire-plugin</artifactId>
          <configuration><argLine>@{argLine}</argLine><forkCount>2</forkCount></configuration>
        </plugin>
      </plugins></build>
    </profile>
    <profile>
      <id>testcontainers</id>
      <dependencies><dependency>
        <groupId>org.testcontainers</groupId><artifactId>testcontainers-postgresql</artifactId><version>2.0.5</version><scope>test</scope>
        <exclusions><exclusion><groupId>*</groupId><artifactId>*</artifactId></exclusion></exclusions>
      </dependency></dependencies>
      <build><plugins><plugin>
        <artifactId>maven-failsafe-plugin</artifactId><version>3.6.1</version>
        <configuration><includes><include>**/ExternalInputTest.java</include></includes></configuration>
        <executions><execution><goals><goal>integration-test</goal><goal>verify</goal></goals></execution></executions>
      </plugin></plugins></build>
    </profile>
    <profile>
      <id>split-tests</id>
      <properties>
        <cacheteria.failsafe>true</cacheteria.failsafe>
        <cacheteria.testcontainers.surefire.default-test>off</cacheteria.testcontainers.surefire.default-test>
      </properties>
      <build><plugins>
        <plugin><artifactId>maven-surefire-plugin</artifactId>
          <configuration><excludes><exclude>**/ExternalInputTest.java</exclude></excludes></configuration>
        </plugin>
        <plugin><artifactId>maven-failsafe-plugin</artifactId>
          <configuration><argLine>@{argLine} -Ddatabase=\${database}</argLine></configuration>
        </plugin>
        <plugin><groupId>org.jacoco</groupId><artifactId>jacoco-maven-plugin</artifactId><version>0.8.16</version>
          <executions><execution><id>integration</id><goals>
            <goal>prepare-agent-integration</goal><goal>report-integration</goal>
          </goals></execution></executions>
        </plugin>
      </plugins></build>
    </profile>
    <profile>
      <id>h2</id>
      <properties>
        <database>h2</database>
        <cacheteria.testcontainers.failsafe.default>off</cacheteria.testcontainers.failsafe.default>
      </properties>
    </profile>
    <profile>
      <id>postgres</id>
      <properties>
        <database>postgres</database>
        <cacheteria.testcontainers.failsafe.default>strict</cacheteria.testcontainers.failsafe.default>
      </properties>
    </profile>
    <profile>
      <id>extra-test-dependency</id>
      <build><plugins><plugin>
        <artifactId>maven-surefire-plugin</artifactId>
        <configuration><additionalClasspathDependencies><additionalClasspathDependency>
          <groupId>org.junit.platform</groupId><artifactId>junit-platform-launcher</artifactId><version>1.11.4</version>
        </additionalClasspathDependency></additionalClasspathDependencies></configuration>
      </plugin></plugins></build>
    </profile>
    <profile>
      <id>multi-release</id>
      <build><plugins><plugin>
        <artifactId>maven-compiler-plugin</artifactId>
        <executions><execution>
          <id>compile-java21-overlay</id><phase>compile</phase><goals><goal>compile</goal></goals>
          <configuration>
            <release>21</release>
            <multiReleaseOutput>true</multiReleaseOutput>
            <compileSourceRoots><compileSourceRoot>\${project.basedir}/src/main/java21</compileSourceRoot></compileSourceRoots>
          </configuration>
        </execution></executions>
      </plugin></plugins></build>
    </profile>
  </profiles>
</project>
EOF
  for m in $MODULES; do
    mkdir -p "$p/$m/src/main/java/demo/$m" "$p/$m/src/test/java/demo/$m"
    local dep=""
    [ -n "$prev" ] && dep="<dependency><groupId>demo</groupId><artifactId>$prev</artifactId><version>\${project.version}</version></dependency>"
    cat > "$p/$m/pom.xml" <<EOF
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0-SNAPSHOT</version></parent>
  <artifactId>$m</artifactId>
  <dependencies>$dep<dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId></dependency></dependencies>
</project>
EOF
    for i in $(seq 1 40); do
      printf 'package demo.%s;\npublic class C%s { public int f(int x){ int s=0; for(int k=0;k<x;k++) s+=k*%s; return s; } }\n' "$m" "$i" "$i" > "$p/$m/src/main/java/demo/$m/C$i.java"
      printf 'package demo.%s;\nimport org.junit.jupiter.api.Test; import static org.junit.jupiter.api.Assertions.*;\nclass C%sTest { @Test void t(){ assertNotEquals("bad", System.getProperty("demo.mode")); assertEquals(0, new C%s().f(1)); } }\n' "$m" "$i" "$i" > "$p/$m/src/test/java/demo/$m/C${i}Test.java"
    done
    prev=$m
  done
  (cd "$p" && git init -q && git add -A && git -c user.email=t@t -c user.name=t commit -qm init)
}

# build <dir> <expected-hits|fail> <description> [mvn args...]
build() {
  local dir=$1 expected=$2 desc=$3; shift 3
  local start end log hits status r got
  start=$SECONDS
  log=$(cd "$dir" && "${MVN:-mvn}" -B -ntp clean verify "$@" 2>&1) && status=ok || status=fail
  end=$SECONDS
  printf '%s\n' "$log" > "$dir.build.log"
  hits=$(grep -o '\[cacheteria\] [0-9]* hits' <<<"$log" | grep -o '[0-9]*' || echo 0)
  got=$hits; [ "$status" = fail ] && got=fail
  if [ "$got" = "$expected" ]; then r=PASS; else r=FAIL; FAILED=1; fi
  printf '%-4s %-52s hits=%-4s expected=%-4s %5ds\n' "$r" "$desc" "$got" "$expected" "$((end - start))"
  if [ "$r" = FAIL ]; then grep -E 'MISS|ERROR' <<<"$log" | head -20; fi
  return 0
}

reset() { git -C "$1" checkout -q -- .; }

mkdir -p "$WORK/main"
generate "$WORK/main"
git -C "$WORK/main" worktree add -q "$WORK/wt1" -b wt1
git -C "$WORK/main" worktree add -q "$WORK/wt2" -b wt2
M=$WORK/main W=$WORK/wt1

(cd "$M" && "${MVN:-mvn}" -B -ntp -N clean -Dcacheteria.repo=false -Dcacheteria.enabled=false > "$WORK/disabled.log" 2>&1)
if grep -Fq '[cacheteria]' "$WORK/disabled.log"; then exit 1; fi

build "$M" 0      "cold build"
test -d "$CACHETERIA_DIR/m2/org/junit"
# A warm session must not sweep unrelated files left by a previous build.
probe=$(find "$CACHETERIA_DIR/worktrees" -name m2 -type d | head -1)/probe/group/lib/1
mkdir -p "$probe"
printf abc > "$probe/lib-1.jar"
printf 'a9993e364706816aba3e25717850c26c9cd0d89d\n' > "$probe/lib-1.jar.sha1"
printf 'lib-1.jar>central=\n' > "$probe/_remote.repositories"
(cd "$M" && "${MVN:-mvn}" -B -ntp -o validate > "$WORK/offline.log" 2>&1)
test -f "$probe/lib-1.jar"
build "$M" $TOTAL "warm rebuild, same checkout"
test "$(grep -Fc '[cacheteria] MODULE HIT ' "$M.build.log")" = 6
build "$W" $TOTAL "warm rebuild, other git worktree"
test "$(grep -Fc '[cacheteria] MODULE HIT ' "$W.build.log")" = 6
for file in test-classes/demo/core/C1Test.class surefire-reports/TEST-demo.core.C1Test.xml core-1.0-SNAPSHOT.jar; do
  cmp "$M/core/target/$file" "$W/core/target/$file"
done
build "$M" 4 "goal-only mode reuses the same actions" -pl core -Dcacheteria.module=false
if grep -Fq 'MODULE HIT' "$M.build.log"; then exit 1; fi
mkdir -p "$M/core/src/test/resources"
echo 'new input' > "$M/core/src/test/resources/probe.txt"
build "$M" 2 "test resources force ordinary goal invalidation" -pl core
grep -Fq 'MISS core surefire:test' "$M.build.log"
cmp "$M/core/src/test/resources/probe.txt" "$M/core/target/test-classes/probe.txt"
rm "$M/core/src/test/resources/probe.txt"
rmdir "$M/core/src/test/resources"

# An abruptly stopped instance can leave both sockets behind with no listener.
python3 - "$CACHETERIA_DIR/run" <<'PY'
from pathlib import Path
import socket, sys
run = Path(sys.argv[1])
run.mkdir(mode=0o700, exist_ok=True)
for name in ("live.sock", "daemon.sock"):
    with socket.socket(socket.AF_UNIX) as stale:
        stale.bind(str(run / name))
PY
build "$M" 4 "stale sockets still allow private engine hits" -pl core
grep -Fq '[INFO] [cacheteria] Live dashboard offline.' "$M.build.log"
grep -Fq 'cacheteria start --daemon' "$M.build.log"
grep -Fq '[INFO] [cacheteria] Shared engine offline; starting a private engine' "$M.build.log"
if grep -Fq -e 'java.net.ConnectException' -e 'java.io.IOException' -e '({})' "$M.build.log"; then
  echo "FAIL unexpected exception or unformatted placeholder in $M.build.log" >&2
  exit 1
fi
cmp "$M/core/target/classes/demo/core/C1.class" "$W/core/target/classes/demo/core/C1.class"
rm "$CACHETERIA_DIR/run/live.sock" "$CACHETERIA_DIR/run/daemon.sock"

# Offline builds must retain Maven's repository unless isolation was explicitly requested.
(
  trap 'echo "FAIL offline repository selection (see $WORK/offline*.log)" >&2' ERR
  unset CACHETERIA_REPO CI GITHUB_ACTIONS
  cd "$WORK/wt2"
  CACHETERIA_DIR="$WORK/offline-store" "${MVN:-mvn}" -B -ntp -o -pl core clean compile \
    "-Dmaven.repo.local.tail=$WORK/cache/m2" > "$WORK/offline.log" 2>&1
  if grep -Fq '[cacheteria] worktree repo' "$WORK/offline.log"; then
    echo 'FAIL offline build changed Maven local repository' >&2
    exit 1
  fi
  grep -Fq '[cacheteria] MISS core compiler:compile' "$WORK/offline.log"
  cmp core/target/classes/demo/core/C1.class "$M/core/target/classes/demo/core/C1.class"
  cd "$M"
  "${MVN:-mvn}" -B -ntp -o -pl core clean compile -Dcacheteria.repo=true > "$WORK/offline-opt-in.log" 2>&1
  grep -Fq '[cacheteria] worktree repo' "$WORK/offline-opt-in.log"
  cmp core/target/classes/demo/core/C1.class "$WORK/wt2/core/target/classes/demo/core/C1.class"
)
echo "PASS offline default and explicit repository isolation"

# A verified hit must not replace existing classes. A new file is an input, not a compiler output.
(
  cd "$W"
  verify=("${MVN:-mvn}" -B -ntp -pl core -Dcacheteria.verifyCompilers=true)
  file=core/target/classes/demo/core/C1.class
  ln "$file" "$WORK/unchanged.class"
  "${verify[@]}" test-compile > "$WORK/verified.log" 2>&1
  for goal in compile testCompile; do
    grep -Fq "HIT  core compiler:$goal (verified in place)" "$WORK/verified.log"
  done
  test "$file" -ef "$WORK/unchanged.class"
  cmp "$file" "$M/$file"
  cp "$file" core/target/classes/Unowned.class
  "${verify[@]}" compile > "$WORK/unowned.log" 2>&1
  grep -Fq 'cache bypassed for core compiler:compile' "$WORK/unowned.log"
  rm -f core/target/classes/Unowned.class
  printf 'corrupt' > "$file"
  "${verify[@]}" compile > "$WORK/changed-output.log" 2>&1
  grep -Fq 'cache bypassed for core compiler:compile' "$WORK/changed-output.log"
  "${verify[@]}" clean test-compile > "$WORK/recovered.log" 2>&1
  cmp "$file" "$M/$file"
)
echo "PASS incremental verification leaves existing files in place and rejects changed outputs"

# An incremental build after a relocated hit must remove classes for deleted sources.
(
  trap 'echo "FAIL incremental deletion after relocated hit (see $WORK/incremental.log)" >&2' ERR
  cd "$W"
  grep -Fxq "$(pwd -P)/core/src/main/java/demo/core/C40.java" core/target/maven-status/maven-compiler-plugin/compile/default-compile/inputFiles.lst
  rm core/src/main/java/demo/core/C40.java core/src/test/java/demo/core/C40Test.java
  "${MVN:-mvn}" -B -ntp -pl core -Dcacheteria.verifyCompilers=true package > "$WORK/incremental.log" 2>&1
  test ! -e core/target/classes/demo/core/C40.class
  test ! -e core/target/test-classes/demo/core/C40Test.class
  jar tf core/target/core-1.0-SNAPSHOT.jar > "$WORK/entries"
  grep -Fxq demo/core/C1.class "$WORK/entries"
  if grep -Fxq demo/core/C40.class "$WORK/entries"; then exit 1; fi
)
echo "PASS incremental deletion after relocated hit"
reset "$W"

# Compiler tracking files must point to this checkout's declared sibling, never the producer.
for checkout in "$M" "$W"; do
  mkdir -p "$checkout/shared/src"
  echo 'class Shared { static int value() { return 1; } }' > "$checkout/shared/src/Shared.java"
  (cd "$checkout" && "${MVN:-mvn}" -B -ntp -pl core -Psibling clean test-compile > "$checkout.sibling.log" 2>&1)
done
grep -Fq 'HIT  core compiler:testCompile' "$W.sibling.log"
cmp "$M/core/target/test-classes/Shared.class" "$W/core/target/test-classes/Shared.class"
tracking=core/target/maven-status/maven-compiler-plugin/testCompile/default-testCompile/inputFiles.lst
python3 - "$M" "$W" "$tracking" <<'PY'
from pathlib import Path
import sys
producer, consumer = (Path(p).resolve() for p in sys.argv[1:3])
before, after = ((p / sys.argv[3]).read_text() for p in (producer, consumer))
assert 'shared/src/Shared.java' in before and before.replace(str(producer), str(consumer)) == after
PY
echo 'class Shared { static int value() { return 2; } }' > "$W/shared/src/Shared.java"
(cd "$W" && "${MVN:-mvn}" -B -ntp -pl core -Psibling clean test-compile > "$W.sibling.log" 2>&1)
grep -Fq 'MISS core compiler:testCompile' "$W.sibling.log"
if cmp -s "$M/core/target/test-classes/Shared.class" "$W/core/target/test-classes/Shared.class"; then exit 1; fi
echo "PASS sibling test roots relocate and invalidate"

# A configured manifest value is output data, not a relocatable input path.
for checkout in "$M" "$W"; do
  (
    cd "$checkout"
    "${MVN:-mvn}" -B -ntp -pl core -Pliteral-manifest clean package > "$checkout.manifest.log" 2>&1
    grep -Fq 'archive configuration contains a machine-specific path' "$checkout.manifest.log"
    cd core
    unzip -p target/core-1.0-SNAPSHOT.jar META-INF/MANIFEST.MF | tr -d '\r' |
      awk '/^ / {line=line substr($0,2);next} {print line;line=$0} END {print line}' |
      grep -Fx "Build-Root: $(pwd -P)"
    printf 'Manifest-Version: 1.0\r\nFixture: portable\r\n\r\n' > custom.mf
    cd ..
    "${MVN:-mvn}" -B -ntp -pl core -Pfile-manifest clean package > "$checkout.file-manifest.log" 2>&1
    unzip -p core/target/core-1.0-SNAPSHOT.jar META-INF/MANIFEST.MF | tr -d '\r' | grep -Fx 'Fixture: portable'
    rm core/custom.mf
  )
done
grep -Fq 'HIT  core jar:jar' "$W.file-manifest.log"

# An unavailable test-only classifier must not prevent a compile-only cache hit.
# The dependency POM is already local; only this classifier's JAR is absent.
sed -i.bak 's@<artifactId>junit-jupiter</artifactId></dependency>@<artifactId>junit-jupiter</artifactId><version>${junit.version}</version><classifier>cacheteria-absent</classifier><scope>test</scope></dependency>@' "$W/core/pom.xml"
rm "$W/core/pom.xml.bak"
(
  cd "$W"
  "${MVN:-mvn}" -B -ntp -o -pl core clean compile
  cmp core/target/classes/demo/core/C1.class "$M/core/target/classes/demo/core/C1.class"
  if "${MVN:-mvn}" -B -ntp -o -pl core test-compile > "$WORK/missing-test.log" 2>&1; then
    echo "Expected test-compile to fail with the missing test dependency" >&2
    exit 1
  fi
  grep -q 'cacheteria-absent' "$WORK/missing-test.log"
) > "$WORK/compile-only.log"
grep -Fq '[cacheteria] HIT  core compiler:compile' "$WORK/compile-only.log"
reset "$W"

echo "// comment" >> "$W/core/src/main/java/demo/core/C1.java"
build "$W" $ALMOST "comment-only change in root module (core)"
reset "$W"
echo "// comment" >> "$W/core/src/test/java/demo/core/C1Test.java"
build "$W" $ALMOST "test-only change in root module (core)"
grep -Fq 'MISS core compiler:testCompile' "$W.build.log"
grep -Fq 'HIT  core jar:jar' "$W.build.log"
if grep -Fq 'MODULE HIT core ' "$W.build.log"; then exit 1; fi
reset "$W"
echo "// comment" >> "$W/app/src/main/java/demo/app/C1.java"
build "$W" $ALMOST "comment-only change in leaf module (app)"
reset "$W"

# A plain JAR packages this module's files, not its runtime classpath.
cp "$W/util/target/util-1.0-SNAPSHOT.jar" "$WORK/util-before.jar"
sed -i.bak 's/s+=k\*1;/s+=k*1+0;/' "$W/core/src/main/java/demo/core/C1.java" && rm "$W/core/src/main/java/demo/core/C1.java.bak"
build "$W" 16     "body change preserves javac and plain downstream JARs"
grep -Fq '[cacheteria] MISS util surefire:test' "$W.build.log"
grep -Fq '[cacheteria] HIT  util compiler:compile' "$W.build.log"
cmp "$WORK/util-before.jar" "$W/util/target/util-1.0-SNAPSHOT.jar"
reset "$W"
printf 'package demo.core; public class Constants { public static final int N = 1; }\n' > "$W/core/src/main/java/demo/core/Constants.java"
printf 'package demo.util; public class Inline { public int n() { return demo.core.Constants.N; } }\n' > "$W/util/src/main/java/demo/util/Inline.java"
for value in 1 2; do
  sed -i.bak "s/N = 1/N = $value/" "$W/core/src/main/java/demo/core/Constants.java"
  (cd "$W" && "${MVN:-mvn}" -B -ntp -o -pl util -am clean compile > "$WORK/inline-$value.log" 2>&1)
  javap -c "$W/util/target/classes/demo/util/Inline.class" | grep -q "iconst_$value"
done
rm "$W/core/src/main/java/demo/core/Constants.java"{,.bak} "$W/util/src/main/java/demo/util/Inline.java"
# Behaviour change that breaks a test: the failure must surface, never be served from cache.
sed -i.bak 's/s+=k\*1;/s+=k*1+1;/' "$W/core/src/main/java/demo/core/C1.java" && rm "$W/core/src/main/java/demo/core/C1.java.bak"
build "$W" fail   "breaking change fails the build (not cached)" -Dcacheteria.analyze=true
"$CACHETERIA_BIN" analyze "$W/target/cacheteria-analysis.json" > "$WORK/failure-analysis"
grep -Fq 'Build failed' "$WORK/failure-analysis"
grep -Eq 'failed +core surefire:test' "$WORK/failure-analysis"
build "$W" fail   "...and fails again on rebuild"
reset "$W"

build "$W" 18     "-DskipTests re-keys surefire only" -DskipTests
build "$W" 3      "fresh tests retain compilation and JAR hits" -pl core -Dcacheteria.tests=false
grep -Fq 'Tests run: 40' "$W.build.log"
build "$W" 3      "disable one test execution" -pl core -Dcacheteria.tests.default-test=false
grep -Fq 'Tests run: 40' "$W.build.log"
echo one > "$W/core/input.txt"
inputs=(-pl core -Dcacheteria.testInputs=input.txt -Dcacheteria.testEnv=DEMO_INPUT)
DEMO_INPUT=one build "$W" 3 "declare test inputs" "${inputs[@]}"
DEMO_INPUT=one build "$W" 4 "same declared inputs" "${inputs[@]}"
DEMO_INPUT=two build "$W" 3 "changed test environment" "${inputs[@]}"
echo two > "$W/core/input.txt"
DEMO_INPUT=two build "$W" 3 "changed test file" "${inputs[@]}"
rm "$W/core/input.txt"
DEMO_INPUT=two build "$W" 3 "missing test input runs normally" "${inputs[@]}"
grep -Fq 'Missing or unreadable declared test input' "$W.build.log"
build "$W" 12     "test-scope dependency upgrade (junit)" -Djunit.version=5.11.3
build "$W" $TOTAL "back to original dependency version"

build "$W" 2 "changing only the compiler plugin classpath re-keys javac" -pl core -Pcompiler-dependency
grep -E 'MISS core compiler:compile .*plugin-classpath' "$W.build.log"
cmp "$M/core/target/classes/demo/core/C1.class" "$W/core/target/classes/demo/core/C1.class"

# Two agents building concurrently in two worktrees, sharing one cache.
echo "// a" >> "$WORK/wt1/api/src/main/java/demo/api/C2.java"
echo "// b" >> "$WORK/wt2/web/src/main/java/demo/web/C3.java"
build "$WORK/wt1" $ALMOST "concurrent: agent 1 (edits api)" > "$WORK/c1.log" &
build "$WORK/wt2" $ALMOST "concurrent: agent 2 (edits web)" > "$WORK/c2.log" &
wait
cat "$WORK/c1.log" "$WORK/c2.log"
if grep -q FAIL "$WORK/c1.log" "$WORK/c2.log"; then FAILED=1; fi
reset "$WORK/wt1"; reset "$WORK/wt2"
build "$WORK/wt2" $TOTAL "after concurrent run, original sources still hit"

# Simulate a class produced before javac, as in a mixed Kotlin/Java module.
# The remaining Java tests still reference C1, which now comes from the earlier step.
mkdir -p "$W/core/src/main/resources/demo/core"
cp "$M/core/target/classes/demo/core/C1.class" "$W/core/src/main/resources/demo/core/"
rm "$W/core/src/main/java/demo/core/C1.java"
build "$W" 3 "pre-existing classes are preserved" -pl core
cmp "$M/core/target/classes/demo/core/C1.class" "$W/core/target/classes/demo/core/C1.class"
grep -Fq 'cache bypassed for core compiler:compile: compiler output already contains class files' "$W.build.log"
rm "$W/core/src/main/resources/demo/core/C1.class"
reset "$W"

# A relocated hit must restore the exact data consumed by the uncached JaCoCo report goal.
build "$M" 3 "JaCoCo records coverage" -pl core -Pcoverage
test -s "$M/core/target/jacoco.exec"
grep -Fq 'demo.core,C1,' "$M/core/target/site/jacoco/jacoco.csv"
build "$W" 4 "JaCoCo data and reports restored in a worktree" -pl core -Pcoverage
cmp "$M/core/target/jacoco.exec" "$W/core/target/jacoco.exec"
cmp "$M/core/target/site/jacoco/jacoco.csv" "$W/core/target/site/jacoco/jacoco.csv"
sed -i.bak 's@<goal>prepare-agent</goal><goal>report</goal></goals>@&<configuration><sessionId>new-session</sessionId></configuration>@' "$W/pom.xml"
build "$W" 3 "JaCoCo option change invalidates tests" -pl core -Pcoverage
grep -Fq 'MISS core surefire:test' "$W.build.log"
grep -Fq 'sessioninfo id="new-session"' "$W/core/target/site/jacoco/jacoco.xml"
mv "$W/pom.xml.bak" "$W/pom.xml"
build "$W" 3 "JaCoCo append mode must run" -pl core -Pcoverage -Djacoco.append=true -Dcacheteria.analyze=true
grep -Fq 'unsupported JaCoCo option (append)' "$W.build.log"
test -s "$W/core/target/jacoco.exec"
grep -Fq 'unsupported JaCoCo option (append)' "$W/core/target/cacheteria-analysis.json"
# Skipping JaCoCo leaves argLine clean, so Surefire is eligible again.
build "$W" 3 "-Djacoco.skip=true re-enables Surefire caching (cold)" -pl core -Pcoverage -Djacoco.skip=true
build "$W" 4 "-Djacoco.skip=true hits Surefire on warm run" -pl core -Pcoverage -Djacoco.skip=true

forks=(-T 2 -pl core -Pfork-coverage -Dcacheteria.forkCoverage=true)
build "$M" 3 "numbered JaCoCo files saved together" "${forks[@]}"
build "$W" 4 "numbered JaCoCo files restored before merge" "${forks[@]}"
grep -Fq 'HIT  core surefire:test' "$W.build.log"
for f in jacoco-1.exec jacoco-2.exec site/jacoco/jacoco.csv; do
  test -s "$M/core/target/$f"
  cmp "$M/core/target/$f" "$W/core/target/$f"
done
build "$W" 3 "fresh test policy overrides fork coverage" "${forks[@]}" -Dcacheteria.tests=false
grep -Fq 'Test result caching disabled' "$W.build.log"

# Multi-module `clean test -T 2` without `package` or ~/.m2 install relies on replaying
# Maven lifecycle phases and project artifact directories on compiler hits.
# First `clean test` switches downstream classpaths from packaged JARs to `target/classes`
# (core hits all 3 steps; dependents resolve `core/target/classes`); second hits all 18 steps.
(
  cd "$W"
  "${MVN:-mvn}" -B -ntp -T 2 clean test -Dcacheteria.testWaitMillis=1000 > "$WORK/parallel-test-1.log" 2>&1
  "${MVN:-mvn}" -B -ntp -T 2 clean test -Dcacheteria.analyze=true > "$WORK/parallel-test-2.log" 2>&1
  "$CACHETERIA_BIN" analyze --html "$WORK/analysis.html" > "$WORK/analysis.txt"
)
grep -Fq '[cacheteria] HIT  core compiler:compile' "$WORK/parallel-test-1.log"
grep -Fq '[cacheteria] 18 hits, 0 misses' "$WORK/parallel-test-2.log"
grep -Fq 'hit: 18 ' "$WORK/analysis.html"
grep -Fq 'Cache opportunities' "$WORK/analysis.html"
grep -Fq '18 of 18 hits timed' "$WORK/analysis.txt"
grep -Eq 'unsupported +core resources:resources' "$WORK/analysis.txt"
grep -Eq 'hit +app surefire:test' "$WORK/analysis.txt"
python3 - "$WORK/parallel-test-2.log" "$W/target/cacheteria-analysis.json" <<'PY'
import json, pathlib, sys
log = pathlib.Path(sys.argv[1]).read_text()
goals = json.loads(pathlib.Path(sys.argv[2]).read_text())["goals"]
unsupported = sum(g["outcome"] == "unsupported" for g in goals)
assert unsupported > 0 and f"{unsupported} unsupported, 18 of {len(goals)} goals reused" in log
PY

# An external input can change without invalidating a cached test result.
cat > "$W/core/src/test/java/demo/core/ExternalInputTest.java" <<'EOF'
package demo.core;
class ExternalInputTest {
    @org.junit.jupiter.api.Test void check() {
        org.junit.jupiter.api.Assumptions.assumeFalse(new java.io.File("skip-container").exists(), "optional feature");
        org.junit.jupiter.api.Assertions.assertFalse(new java.io.File("offline").exists(), "service offline");
    }
}
EOF
build "$W" 2 "uncached tests still produce reports" -pl core -Dcacheteria.tests=false
test -s "$W/core/target/surefire-reports/TEST-demo.core.ExternalInputTest.xml"
grep -Fq '1 disabled, 2 of ' "$W.build.log"
build "$W" 3 "uncached tests did not populate the cache" -pl core
grep -Fq 'MISS core surefire:test' "$W.build.log"
# Exercise dependency detection and a changing external service without requiring Docker.
containers=(-pl core -Ptestcontainers -Dcacheteria.extended=true -Dcacheteria.testcontainers=strict)
build "$W" 2 "Testcontainers changes the test classpath" "${containers[@]}"
build "$W" 3 "Testcontainers keeps compilation and JAR hits" "${containers[@]}"
for goal in surefire:test failsafe:integration-test; do
  grep -Fq "cache bypassed for core $goal: Testcontainers strict mode" "$W.build.log"
done
test -s "$W/core/target/failsafe-reports/TEST-demo.core.ExternalInputTest.xml"
touch "$W/core/offline"
build "$W" fail "Testcontainers reruns tests on an unchanged build" "${containers[@]}"
grep -Fq 'service offline' "$W.build.log"
build "$W" fail "fresh tests ignore cached success" -pl core -Dcacheteria.tests=false
grep -Fq 'service offline' "$W.build.log"
grep -Fq 'HIT  core compiler:testCompile' "$W.build.log"
rm "$W/core/offline"

# Simulate the Docker CLI without depending on the host daemon or any images.
mkdir -p "$WORK/bin"
cat > "$WORK/bin/docker" <<'EOF'
#!/bin/sh
if test "$1" = image && test "$2" = ls; then
  test "$DEMO_IMAGE" != unavailable || exit 1
  if test "$DEMO_IMAGE" = changing; then
    if test -e "$CACHETERIA_DIR/pulled"; then DEMO_IMAGE=3; else DEMO_IMAGE=1; touch "$CACHETERIA_DIR/pulled"; fi
  fi
  printf 'demo|latest|<none>|sha256:%064d\n' "${DEMO_IMAGE:-1}"
  exit 0
fi
test "$1" = info && test "$2" = --format || exit 1
echo probe >> "$CACHETERIA_DIR/probes"
test "$DEMO_DOCKER" != down || exit 1
echo "$DEMO_DOCKER|28.0.0|linux|x86_64|6.1"
EOF
chmod +x "$WORK/bin/docker"
auto=(-pl core -Ptestcontainers -Dcacheteria.extended=true)
PATH="$WORK/bin:$PATH" DEMO_DOCKER=first build "$W" 3 "auto stores successful test executions" "${auto[@]}"
test "$(wc -l < "$CACHETERIA_DIR/probes")" -eq 1
for suite in surefire failsafe; do
  cp "$W/core/target/$suite-reports/TEST-demo.core.ExternalInputTest.xml" "$WORK/$suite.xml"
done
PATH="$WORK/bin:$PATH" DEMO_DOCKER=first build "$W" 5 "auto reuses results on the same Docker engine" "${auto[@]}"
for suite in surefire failsafe; do
  cmp "$WORK/$suite.xml" "$W/core/target/$suite-reports/TEST-demo.core.ExternalInputTest.xml"
done
PATH="$WORK/bin:$PATH" DEMO_DOCKER=first DEMO_IMAGE=2 build "$W" 3 "retagged Docker image invalidates suites" "${auto[@]}"
grep -Fq 'changed: docker-images-v1' "$W.build.log"
PATH="$WORK/bin:$PATH" DEMO_DOCKER=first DEMO_IMAGE=unavailable build "$W" 3 "unknown Docker inventory bypasses reuse" "${auto[@]}"
grep -Fq 'image inventory unavailable' "$W.build.log"
PATH="$WORK/bin:$PATH" DEMO_DOCKER=pull DEMO_IMAGE=changing build "$W" 3 "images pulled during tests prevent save" "${auto[@]}"
grep -Fq 'could not store core surefire:test: Testcontainers auto mode - Docker images changed during tests' "$W.build.log"
PATH="$WORK/bin:$PATH" DEMO_DOCKER=pull build "$W" 3 "old inventory cannot restore the changed run" "${auto[@]}"
grep -Fq 'MISS core surefire:test' "$W.build.log"
touch "$W/core/skip-container"
PATH="$WORK/bin:$PATH" DEMO_DOCKER=second build "$W" 3 "changed Docker engine invalidates both suites" "${auto[@]}"
grep -Fq 'unexpected skip' "$W.build.log"
grep -Fq 'demo.core.ExternalInputTest#check' "$W.build.log"
expected='-Dcacheteria.expectedSkips.surefire.default-test=demo.core.ExternalInputTest#check=Assumption failed: optional feature'
PATH="$WORK/bin:$PATH" DEMO_DOCKER=second build "$W" 3 "declared unit skip is eligible" "${auto[@]}" "$expected"
grep -Fq 'MISS core surefire:test' "$W.build.log"
cp "$W/core/target/surefire-reports/TEST-demo.core.ExternalInputTest.xml" "$WORK/skipped.xml"
PATH="$WORK/bin:$PATH" DEMO_DOCKER=second build "$W" 4 "declared skip restores only the unit suite" "${auto[@]}" "$expected"
grep -Fq 'HIT  core surefire:test' "$W.build.log"
grep -Fq 'could not store core failsafe:integration-test' "$W.build.log"
cmp "$WORK/skipped.xml" "$W/core/target/surefire-reports/TEST-demo.core.ExternalInputTest.xml"
PATH="$WORK/bin:$PATH" DEMO_DOCKER=second build "$W" 3 "a different skip reason invalidates reuse" "${auto[@]}" "$expected changed"
grep -Fq 'could not store core surefire:test' "$W.build.log"
rm "$W/core/skip-container"
PATH="$WORK/bin:$PATH" DEMO_DOCKER=second build "$W" 3 "skipped tests were not saved" "${auto[@]}"
grep -Fq 'skipped="0"' "$W/core/target/surefire-reports/TEST-demo.core.ExternalInputTest.xml"
touch "$W/core/offline"
PATH="$WORK/bin:$PATH" DEMO_DOCKER=down build "$W" fail "Docker unavailable cannot hide a new failure" "${auto[@]}"
grep -Fq 'Testcontainers auto mode - Docker unavailable' "$W.build.log"
grep -Fq 'service offline' "$W.build.log"
rm "$W/core/offline"

# An uncached Failsafe can append one session to restored unit coverage.
shared=(-pl core -Ptestcontainers,coverage -Dcacheteria.testcontainers.surefire.default-test=off)
build "$W" 3 "unit coverage before uncached Failsafe" "${shared[@]}"
cp "$W/core/target/surefire-reports/TEST-demo.core.C1Test.xml" "$WORK/unit.xml"
build "$W" 4 "fresh Failsafe appends to restored unit coverage" "${shared[@]}"
grep -Fq 'HIT  core surefire:test' "$W.build.log"
grep -Fq 'Running demo.core.ExternalInputTest' "$W.build.log"
cmp "$WORK/unit.xml" "$W/core/target/surefire-reports/TEST-demo.core.C1Test.xml"
test "$(grep -o '<sessioninfo ' "$W/core/target/site/jacoco/jacoco.xml" | wc -l)" -eq 2

# Simulate a self-contained H2 suite and a live service without requiring Docker.
h2=(-pl core -Ptestcontainers,coverage,split-tests,h2 -Dcacheteria.analyze=true)
postgres=(-pl core -Ptestcontainers,coverage,split-tests,postgres)
build "$W" 3 "separate unit and H2 test executions" "${h2[@]}"
cp "$W/core/target/"{jacoco.exec,jacoco-it.exec} "$WORK/"
cp "$W/core/target/failsafe-reports/TEST-demo.core.ExternalInputTest.xml" "$WORK/h2.xml"
build "$W" 5 "both scoped opt-outs restore coverage and reports" "${h2[@]}"
cmp "$WORK/h2.xml" "$W/core/target/failsafe-reports/TEST-demo.core.ExternalInputTest.xml"
for f in jacoco.exec jacoco-it.exec; do cmp "$WORK/$f" "$W/core/target/$f"; done
grep -Fq 'name="database" value="h2"' "$WORK/h2.xml"
build "$W" 4 "explicit Failsafe disable overrides extended" "${h2[@]}" -Dcacheteria.extended=true -Dcacheteria.failsafe=false
grep -Fq 'Running demo.core.ExternalInputTest' "$W.build.log"
build "$W" 3 "PostgreSQL profile cannot reuse H2 tests" "${postgres[@]}"
grep -Fq 'name="database" value="postgres"' "$W/core/target/failsafe-reports/TEST-demo.core.ExternalInputTest.xml"
touch "$W/core/offline"
build "$W" fail "unit hit cannot hide integration failure" "${postgres[@]}"
grep -Fq 'HIT  core surefire:test' "$W.build.log"
grep -Fq 'cache bypassed for core failsafe:integration-test: Testcontainers strict mode' "$W.build.log"
grep -Fq 'service offline' "$W.build.log"
rm "$W/core/offline"
build "$W" 5 "switch back to H2" "${h2[@]}"
cmp "$WORK/h2.xml" "$W/core/target/failsafe-reports/TEST-demo.core.ExternalInputTest.xml"

# The child adds a second binding to the parent's execution, as in Spring Boot projects.
sed -i.bak 's|</project>|<build><plugins><plugin><artifactId>maven-failsafe-plugin</artifactId><executions><execution><id>integration-test</id><goals><goal>integration-test</goal></goals></execution></executions></plugin></plugins></build></project>|' "$W/core/pom.xml"
build "$W" 3 "inherited duplicate bindings bypass before save" "${h2[@]}"
build "$W" 4 "overlapping reports never restore or append coverage" "${h2[@]}"
grep -Fq 'Overlapping test outputs for failsafe (default) and failsafe (integration-test)' "$W.build.log"
test "$(grep -o '<sessioninfo ' "$W/core/target/site/jacoco-it/jacoco.xml" | wc -l)" -eq 1
"$CACHETERIA_BIN" analyze "$W/core/target/cacheteria-analysis.json" > "$WORK/conflicts.txt"
grep -Fq 'Check inherited test bindings' "$WORK/conflicts.txt"
mv "$W/core/pom.xml.bak" "$W/core/pom.xml"

sed -i.bak 's/return s;/return s * 2;/' "$W/core/src/main/java/demo/core/C1.java"
build "$W" 1 "Java bytecode edit invalidates both test results" "${h2[@]}"
grep -Fq 'HIT  core compiler:testCompile' "$W.build.log"
for goal in surefire:test failsafe:integration-test; do grep -Fq "MISS core $goal" "$W.build.log"; done
mv "$W/core/src/main/java/demo/core/C1.java.bak" "$W/core/src/main/java/demo/core/C1.java"
sed -i.bak 's/assertFalse(new java.io.File("offline").exists()/assertFalse(true/' "$W/core/src/test/java/demo/core/ExternalInputTest.java"
for attempt in 1 2; do
  build "$W" fail "failed integration result never reused ($attempt)" "${h2[@]}"
  grep -Fq 'service offline' "$W.build.log"
  grep -Fq 'could not store core failsafe:integration-test' "$W.build.log"
done
rm "$W/core/src/test/java/demo/core/ExternalInputTest.java"{,.bak}

# Maven user properties promoted to Surefire system properties must participate in the key.
build "$W" 3 "new -Ddemo.mode=good re-keys Surefire" -pl core -Ddemo.mode=good
build "$W" 4 "same -Ddemo.mode=good hits Surefire" -pl core -Ddemo.mode=good
build "$W" fail "-Ddemo.mode=bad invalidates Surefire and fails" -pl core -Ddemo.mode=bad
build "$W" 3 "one multiline property passes" -pl core $'-Ddemo.a=ok\ndemo.mode=bad'
build "$W" fail "two distinct properties must not reuse a multiline value" -pl core -Ddemo.a=ok -Ddemo.mode=bad
grep -Fq 'expected: not equal but was: <bad>' "$W.build.log"

# The same pair of files in opposite roles must select different tests.
filters=(-pl core -Dsurefire.includesFile=include.txt -Dsurefire.excludesFile=exclude.txt)
for selected in 1 2; do
  printf '**/C%sTest.java\n' "$selected" > "$W/core/include.txt"
  printf '**/C%sTest.java\n' "$((3 - selected))" > "$W/core/exclude.txt"
  build "$W" 3 "Surefire filter files select C${selected}Test" "${filters[@]}"
  test -s "$W/core/target/surefire-reports/TEST-demo.core.C${selected}Test.xml"
  test ! -e "$W/core/target/surefire-reports/TEST-demo.core.C$((3 - selected))Test.xml"
done
rm "$W/core/include.txt" "$W/core/exclude.txt"

printf '%s\n' '-Ddemo.mode=good' > "$W/core/options.txt"
build "$W" 3 "test JVM argument file bypasses Surefire" -pl core -DargLine=@options.txt
grep -Fq 'test JVM argument files are not fingerprinted' "$W.build.log"
printf '%s\n' '-Ddemo.mode=bad' > "$W/core/options.txt"
build "$W" fail "edited JVM argument file exposes failing tests" -pl core -DargLine=@options.txt
grep -Fq 'expected: not equal but was: <bad>' "$W.build.log"
rm "$W/core/options.txt"

# Ordinary user properties remain literal even when they match Maven 4's injected paths.
for checkout in "$M" "$W"; do
  root=$(cd "$checkout" && pwd -P)
  build "$checkout" 3 "literal checkout property re-keys Surefire" -pl core "-Ddemo.mode=$root"
  grep -Fq "name=\"demo.mode\" value=\"$root\"" "$checkout/core/target/surefire-reports/TEST-demo.core.C1Test.xml"
done

# Simulate an incompatible engine that omits the key, file count and state.
cat > "$WORK/incomplete-engine" <<'EOF'
#!/bin/sh
while read -r request; do
  printf '%s\n' '{"hit":true}'
done
EOF
chmod +x "$WORK/incomplete-engine"
build "$W" fail "incomplete hits cannot hide failing tests" -o -pl core -Ddemo.mode=bad \
  -Dcacheteria.repo=false "-Dmaven.repo.local.tail=$CACHETERIA_DIR/m2" \
  -Dcacheteria.daemon=false "-Dcacheteria.bin=$WORK/incomplete-engine"
grep -Fq 'cache bypassed for core surefire:test: invalid or missing engine response field' "$W.build.log"
grep -Fq 'expected: not equal but was: <bad>' "$W.build.log"

# A stalled private engine must not delay startup indefinitely or be retried by every goal.
cat > "$WORK/stalled-engine" <<'EOF'
#!/bin/sh
read -r request
exec sleep 20
EOF
chmod +x "$WORK/stalled-engine"
build "$W" 0 "stalled engine falls back to Maven" -o -pl core "-Dmaven.repo.local.tail=$CACHETERIA_DIR/m2" \
  -Dcacheteria.daemon=false "-Dcacheteria.bin=$WORK/stalled-engine" -Dcacheteria.timeoutMillis=500
grep -Fq 'repo_open timed out after 500 ms' "$W.build.log"
cmp "$M/core/target/classes/demo/core/C1.class" "$W/core/target/classes/demo/core/C1.class"

# Ignored test failures must bypass rather than store failing reports as a cache entry.
build "$W" 3 "testFailureIgnore bypasses Surefire" -pl core -Ddemo.mode=bad -Dmaven.test.failure.ignore=true
grep -Fq 'Surefire testFailureIgnore=true is not cacheable' "$W.build.log"
build "$W" fail "ignored failure was not cached" -pl core -Ddemo.mode=bad

# Multi-release compiler overlay (`META-INF/versions/21`) and Bnd-LastModified normalization.
mkdir -p "$W/core/src/main/java21/demo/core" "$W/core/src/main/resources/META-INF"
printf 'package demo.core;\npublic class Overlay21 { public static int v() { return 21; } }\n' > "$W/core/src/main/java21/demo/core/Overlay21.java"
printf 'Manifest-Version: 1.0\r\nBnd-LastModified: 1700000000001\r\nBundle-Version: 1.0.0\r\n' > "$W/core/src/main/resources/META-INF/MANIFEST.MF"
build "$W" 0 "multi-release + manifest cold build" -pl core -Pmulti-release
test -f "$W/core/target/classes/META-INF/versions/21/demo/core/Overlay21.class"
printf 'Manifest-Version: 1.0\r\nBnd-LastModified: 1799999999999\r\nBundle-Version: 1.0.0\r\n' > "$W/core/src/main/resources/META-INF/MANIFEST.MF"
build "$W" 3 "multi-release overlay + Bnd-LastModified warm hits" -pl core -Pmulti-release
test -f "$W/core/target/classes/META-INF/versions/21/demo/core/Overlay21.class"
printf 'package demo.core;\npublic class Overlay21 { public static int v() { return 22; } }\n' > "$W/core/src/main/java21/demo/core/Overlay21.java"
build "$W" 2 "editing multi-release source invalidates overlay" -pl core -Pmulti-release
grep -Fq '[cacheteria] MISS core compiler:compile' "$W.build.log"
rm -rf "$W/core/src/main/java21" "$W/core/src/main/resources"
reset "$W"

build "$W" 3 "Surefire extra dependencies bypass the cache" -pl core -Pextra-test-dependency
grep -Fq 'Surefire additionalClasspathDependencies is not fingerprinted' "$W.build.log"

mkdir -p "$WORK/extra-test-classes"
cat > "$W/core/src/test/java/demo/core/ExtraClasspathTest.java" <<'EOF'
package demo.core;
import org.junit.jupiter.api.Test;
import static org.junit.jupiter.api.Assertions.*;
class ExtraClasspathTest {
    @Test void usesExtraResource() throws Exception {
        try (var input = getClass().getResourceAsStream("/cacheteria-extra-input.txt")) {
            assertNotNull(input);
            assertEquals("expected", new String(input.readAllBytes(), java.nio.charset.StandardCharsets.UTF_8));
        }
    }
}
EOF
printf 'expected' > "$WORK/extra-test-classes/cacheteria-extra-input.txt"
build "$W" 2 "Surefire extra path is available to tests (cold)" -pl core \
  "-Dmaven.test.additionalClasspath=$WORK/extra-test-classes"
build "$W" 4 "Surefire extra path hits when unchanged (warm)" -pl core \
  "-Dmaven.test.additionalClasspath=$WORK/extra-test-classes"
printf 'changed' > "$WORK/extra-test-classes/cacheteria-extra-input.txt"
build "$W" fail "changed extra classpath contents invalidate and fail tests" -pl core \
  "-Dmaven.test.additionalClasspath=$WORK/extra-test-classes"
grep -Fq 'expected: <expected> but was: <changed>' "$W.build.log"
rm -f "$W/core/src/test/java/demo/core/ExtraClasspathTest.java"
reset "$W"

# Non-class resource edits in `core` (e.g. build-timestamped version properties)
# must re-run Surefire (runtime observes resources) while preserving downstream
# `compile` and `testCompile` hits via `compile_only` classpath hashing.
mkdir -p "$W/core/src/main/resources"
printf 'build.time=1\n' > "$W/core/src/main/resources/build.properties"
# core: compile misses (output-resources changed), testCompile hits (compile_only), surefire & jar miss;
# 5 downstream modules: compile + testCompile + plain JAR hit, Surefire misses.
build "$W" 16 "resource-only edit in core preserves downstream compiles"
printf 'build.time=2\n' > "$W/core/src/main/resources/build.properties"
build "$W" 16 "changing resource timestamp preserves downstream compiles"
mv "$W/core/src/main/resources/build.properties" "$W/core/src/main/resources/renamed.properties"
build "$W" 1 "renaming a compiler resource invalidates javac" -pl core
grep -Fq 'MISS core compiler:compile' "$W.build.log"
cmp "$W/core/src/main/resources/renamed.properties" "$W/core/target/classes/renamed.properties"
rm -rf "$W/core/src/main/resources"
reset "$W"
build "$W" $TOTAL "restoring clean tree hits all steps"

# On Maven 4, a fully-hit `clean verify` must replay MojoStarted/lifecycle phases so
# `.mvn/target/project-local-repo` is populated and a subsequent partial `-pl .,app verify` succeeds.
if "${MVN:-mvn}" --version 2>&1 | grep -Fq "Apache Maven 4."; then
  cmp "$W/.mvn/target/project-local-repo/demo/core/1.0-SNAPSHOT/core-1.0-SNAPSHOT.jar" "$W/core/target/core-1.0-SNAPSHOT.jar"
  (cd "$W" && "${MVN:-mvn}" -B -ntp -o -pl .,app verify > "$WORK/mvn4-partial.log" 2>&1)
fi

# Concurrent `mvn install` of conflicting non-SNAPSHOT 2.7.0 artifacts in two git worktrees:
# each worktree's standalone `-pl util test` must resolve its own installed `core:2.7.0` from its
# overlay, never leak `demo` into the shared pool, and propagate tail/local properties to Surefire forks.
for wt_idx in 1 2; do
  WT_DIR="$WORK/wt$wt_idx"
  VAL=$((wt_idx * 100))
  sed -i.bak 's/1.0-SNAPSHOT/2.7.0/g' "$WT_DIR/pom.xml" "$WT_DIR"/*/pom.xml && rm -f "$WT_DIR"/*.bak "$WT_DIR"/*/*.bak
  printf 'package demo.core;\npublic class C1 { public int f(int x){ return %s; } }\n' "$VAL" > "$WT_DIR/core/src/main/java/demo/core/C1.java"
  printf 'package demo.core;\nimport org.junit.jupiter.api.Test; import static org.junit.jupiter.api.Assertions.*;\nclass C1Test { @Test void t(){ assertEquals(%s, new C1().f(1)); assertTrue(System.getProperty("maven.repo.local", "").contains("worktrees")); assertTrue(System.getProperty("maven.repo.local.tail", "").contains("/m2")); } }\n' "$VAL" > "$WT_DIR/core/src/test/java/demo/core/C1Test.java"
  printf 'package demo.util;\nimport demo.core.C1; import org.junit.jupiter.api.Test; import static org.junit.jupiter.api.Assertions.*;\nclass C1Test { @Test void t(){ assertEquals(%s, new C1().f(1)); } }\n' "$VAL" > "$WT_DIR/util/src/test/java/demo/util/C1Test.java"
done
(cd "$WORK/wt1" && "${MVN:-mvn}" -B -ntp -pl .,core,util install > "$WORK/inst1.log" 2>&1) &
p1=$!
(cd "$WORK/wt2" && "${MVN:-mvn}" -B -ntp -pl .,core,util install > "$WORK/inst2.log" 2>&1) &
p2=$!
iso_ok=0
wait "$p1" || iso_ok=1
wait "$p2" || iso_ok=1
for wt_idx in 1 2; do
  echo "// force fresh util test run $wt_idx" >> "$WORK/wt$wt_idx/util/src/test/java/demo/util/C1Test.java"
done
(cd "$WORK/wt1" && "${MVN:-mvn}" -B -ntp -o -pl util clean test -Dcacheteria.daemon=false >> "$WORK/inst1.log" 2>&1) || iso_ok=1
(cd "$WORK/wt2" && "${MVN:-mvn}" -B -ntp -o -pl util clean test -Dcacheteria.daemon=false >> "$WORK/inst2.log" 2>&1) || iso_ok=1
if cmp -s "$WORK/wt1/core/target/core-2.7.0.jar" "$WORK/wt2/core/target/core-2.7.0.jar"; then iso_ok=1; fi
[ ! -e "$CACHETERIA_DIR/m2/demo" ] || iso_ok=1
[ -d "$CACHETERIA_DIR/m2/org/junit" ] || iso_ok=1
if [ "$iso_ok" = 0 ]; then echo "PASS concurrent non-SNAPSHOT 2.7.0 install isolation"; else echo "FAIL concurrent non-SNAPSHOT 2.7.0 install isolation"; cat "$WORK/inst1.log" "$WORK/inst2.log"; FAILED=1; fi
reset "$WORK/wt1"; reset "$WORK/wt2"

# Deleted git worktree overlay is pruned by `cacheteria gc`.
git -C "$WORK/main" worktree add -q "$WORK/wt-ephemeral" -b wt-ephemeral
(cd "$WORK/wt-ephemeral" && "${MVN:-mvn}" -B -ntp -o -pl core validate > /dev/null 2>&1)
git -C "$WORK/main" worktree remove --force "$WORK/wt-ephemeral"
gc_out=$("$CACHETERIA_BIN" gc --grace-secs 0 --max-size 5G)
if grep -Fq "1 dead worktrees" <<<"$gc_out"; then echo "PASS gc prunes deleted git worktree overlay"; else echo "FAIL gc prunes deleted git worktree overlay ($gc_out)"; FAILED=1; fi

# One shared background instance serves the same warm store, including parallel `-T 2` threads.
check() { # check <description> <condition-exit-status>
  if [ "$2" = 0 ]; then echo "PASS $1"; else echo "FAIL $1"; FAILED=1; fi
}
"$CACHETERIA_BIN" start --daemon | grep -v '^Dashboard:'
trap '"$CACHETERIA_BIN" stop >/dev/null 2>&1 || true' EXIT
build "$WORK/wt2" $TOTAL "warm rebuild through the shared instance"
status=0; grep -q 'using the running instance' "$WORK/wt2.build.log" || status=1
check "Maven connected to the running instance" $status
# First `-T 2` `clean verify` re-keys dependent Surefire runs (`parallelMavenExecution=true`),
# reusing all 12 compiles + 6 jars + core Surefire (19 hits); second `-T 2` build hits all 24 steps.
build "$WORK/wt2" 19 "first -T 2 verify through shared instance" -T 2
build "$WORK/wt2" $TOTAL "warm -T 2 verify through shared instance" -T 2
grep -Fq 'MODULE HIT app (4 goals)' "$WORK/wt2.build.log"
# The dashboard observes the whole Maven session, not only successful cache requests.
python3 - "$CACHETERIA_BIN" <<'PY'
import json, subprocess, sys, urllib.request
status = subprocess.check_output([sys.argv[1], "status"], text=True)
url = next(line.split()[1] for line in status.splitlines() if line.startswith("Dashboard:"))
base, key = url.split("#")
request = urllib.request.Request(base + "builds/0", headers={"X-Cacheteria": key})
with urllib.request.urlopen(request, timeout=5) as response:
    data = json.load(response)
assert len(data["builds"]) == 3
latest = data["builds"][0]
assert latest["state"] == "passed" and latest["worktree"] == "wt2"
assert latest["counts"]["hit"] == 24
assert data["settings"]["repo"] == {"value": "true", "source": "CACHETERIA_REPO"}
assert any(g["goal"] == "surefire:test" and g["settings"]["tests"]["value"] == "true" for g in data["goals"])
assert all(g["original_execution_ns"] > 0 for g in data["goals"] if g["outcome"] == "hit")
assert any(g.get("advice") for g in data["goals"])
assert any(g["outcome"] == "unsupported" and g["goal"] == "clean:clean" for g in data["goals"])
assert all(g["start_ns"] + g["duration_ns"] <= latest["elapsed_ns"] for g in data["goals"])
assert data["can_apply"] and data["pending"] is None
change = urllib.request.Request(base + "settings/" + str(latest["id"]),
    data=json.dumps({"apply": ["tests=false", "analyze=true"]}).encode(),
    headers={"X-Cacheteria": key, "Origin": base.rstrip("/"), "Content-Type": "application/json"})
with urllib.request.urlopen(change, timeout=5) as response:
    assert response.status == 204
PY
test ! -e "$WORK/wt2/target/cacheteria-analysis.json"
status=0; "$CACHETERIA_BIN" start >/dev/null 2>&1 && status=1
check "a second instance is refused" $status
log="$CACHETERIA_DIR/run/daemon.log"
status=0
[ "$(grep -c 'build #[0-9]* parent |' "$log")" = 3 ] || status=1
[ "$(grep -c "$TOTAL steps | $TOTAL hits (100%), 0 misses" "$log")" = 2 ] || status=1
grep -q "$TOTAL steps | 19 hits (79%), 5 misses" "$log" || status=1
grep -Eq ' HIT | MISS | SAVE | connected | disconnected ' "$log" && status=1
check "one compact summary per Maven build, including -T 2" $status

# The next invocation, not the observed build, receives the queued policy before any workers start.
build "$WORK/wt2" 18 "dashboard forces fresh tests for the next build" -T 2
python3 - "$WORK/wt2/target/cacheteria-analysis.json" <<'PY'
import json, sys
with open(sys.argv[1]) as report:
    goals = json.load(report)["goals"]
assert sum(g["goal"] == "surefire:test" and g["outcome"] == "disabled" for g in goals) == 6
assert sum(g["goal"] == "compiler:compile" and g["outcome"] == "hit" for g in goals) == 6
PY
grep -Fq 'Tests run: 40, Failures: 0' "$WORK/wt2.build.log"
build "$WORK/wt2" $TOTAL "dashboard overrides are consumed once" -T 2
test ! -e "$WORK/wt2/target/cacheteria-analysis.json"
"$CACHETERIA_BIN" stop

"$CACHETERIA_BIN" stats
[ $FAILED = 0 ] && echo "ALL SCENARIOS PASSED" || echo "SOME SCENARIOS FAILED"
exit $FAILED
