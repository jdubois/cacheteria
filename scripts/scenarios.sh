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
<extensions><extension><groupId>io.github.jdubois.cacheteria</groupId><artifactId>cacheteria-maven-extension</artifactId><version>0.1.0-SNAPSHOT</version></extension></extensions>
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
      printf 'package demo.%s;\nimport org.junit.jupiter.api.Test; import static org.junit.jupiter.api.Assertions.*;\nclass C%sTest { @Test void t(){ assertEquals(0, new C%s().f(1)); } }\n' "$m" "$i" "$i" > "$p/$m/src/test/java/demo/$m/C${i}Test.java"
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

build "$M" 0      "cold build"
build "$M" $TOTAL "warm rebuild, same checkout"
build "$W" $TOTAL "warm rebuild, other git worktree"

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
reset "$W"
echo "// comment" >> "$W/app/src/main/java/demo/app/C1.java"
build "$W" $ALMOST "comment-only change in leaf module (app)"
reset "$W"

# Bytecode change in core: every downstream classpath contains core -> nothing may hit.
sed -i.bak 's/s+=k\*1;/s+=k*1+0;/' "$W/core/src/main/java/demo/core/C1.java" && rm "$W/core/src/main/java/demo/core/C1.java.bak"
build "$W" 0      "bytecode change in core invalidates all dependents"
reset "$W"
# Behaviour change that breaks a test: the failure must surface, never be served from cache.
sed -i.bak 's/s+=k\*1;/s+=k*1+1;/' "$W/core/src/main/java/demo/core/C1.java" && rm "$W/core/src/main/java/demo/core/C1.java.bak"
build "$W" fail   "breaking change fails the build (not cached)"
build "$W" fail   "...and fails again on rebuild"
reset "$W"

build "$W" 18     "-DskipTests re-keys surefire only" -DskipTests
build "$W" 12     "test-scope dependency upgrade (junit)" -Djunit.version=5.11.3
build "$W" $TOTAL "back to original dependency version"

# Multi-module test-compile without package: COMPILE hit must replay project.artifact.file=target/classes.
(cd "$W" && "${MVN:-mvn}" -B -ntp clean test-compile > "$WORK/test-compile.log" 2>&1)

# On Maven 4, a fully-hit `clean verify` must replay MojoStarted/lifecycle phases so
# `.mvn/target/project-local-repo` is populated and a subsequent partial `-pl .,app verify` succeeds.
build "$W" $TOTAL "warm clean verify before partial build"
if "${MVN:-mvn}" --version 2>&1 | grep -Fq "Apache Maven 4."; then
  cmp "$W/.mvn/target/project-local-repo/demo/core/1.0-SNAPSHOT/core-1.0-SNAPSHOT.jar" "$W/core/target/core-1.0-SNAPSHOT.jar"
  (cd "$W" && "${MVN:-mvn}" -B -ntp -o -pl .,app verify > "$WORK/mvn4-partial.log" 2>&1)
fi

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
# Standalone `-pl util test` (without `-am` and with `-Dcacheteria.enabled=false` so Surefire
# genuinely executes against the overlay-resolved `demo:core:2.7.0` JAR) must see each worktree's own value:
for wt_idx in 1 2; do
  echo "// force fresh util test run $wt_idx" >> "$WORK/wt$wt_idx/util/src/test/java/demo/util/C1Test.java"
done
(cd "$WORK/wt1" && "${MVN:-mvn}" -B -ntp -o -pl util clean test -Dcacheteria.daemon=false >> "$WORK/inst1.log" 2>&1) || iso_ok=1
(cd "$WORK/wt2" && "${MVN:-mvn}" -B -ntp -o -pl util clean test -Dcacheteria.daemon=false >> "$WORK/inst2.log" 2>&1) || iso_ok=1
# Installed `core-2.7.0.jar` bytes in the two worktrees must differ and never enter the shared pool:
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

# One shared background instance serves the same warm store; Maven connects instead of spawning.
check() { # check <description> <condition-exit-status>
  if [ "$2" = 0 ]; then echo "PASS $1"; else echo "FAIL $1"; FAILED=1; fi
}
"$CACHETERIA_BIN" start --daemon
trap '"$CACHETERIA_BIN" stop >/dev/null 2>&1 || true' EXIT
build "$WORK/wt2" $TOTAL "warm rebuild through the shared instance"
status=0; grep -q 'using the running instance' "$WORK/wt2.build.log" || status=1
check "Maven connected to the running instance" $status
served=$(grep -c ' HIT ' "$CACHETERIA_DIR/run/daemon.log" || true)
status=0; [ "$served" = "$TOTAL" ] || status=1
check "instance logged $TOTAL hits (saw $served)" $status
status=0; "$CACHETERIA_BIN" start >/dev/null 2>&1 && status=1
check "a second instance is refused" $status
"$CACHETERIA_BIN" stop

"$CACHETERIA_BIN" stats
[ $FAILED = 0 ] && echo "ALL SCENARIOS PASSED" || echo "SOME SCENARIOS FAILED"
exit $FAILED
