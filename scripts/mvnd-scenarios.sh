#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/cacheteria-mvnd.XXXXXX")
echo "mvnd workspace: $work"
export MVND_DAEMON_STORAGE="$work/daemon"
export CACHETERIA_BIN="$root/engine/target/release/cacheteria"
mkdir -p "$work/src/main/java" "$MVND_DAEMON_STORAGE"
cd "$work"
daemon() {
  mvnd "-Dmvnd.registry=$work/daemon/registry.bin" "-Dmvnd.daemonStorage=$work/daemon" "$@"
}
trap 'daemon --stop' EXIT
cat > pom.xml <<'EOF'
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>demo</groupId><artifactId>reuse</artifactId><version>1</version>
  <properties><maven.compiler.release>17</maven.compiler.release></properties>
  <build><plugins><plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin></plugins></build>
</project>
EOF
printf 'public class Value { public int n() {return 1;} }\n' > src/main/java/Value.java
build() {
  local log=$1 store=$2
  shift 2
  daemon -B -ntp -Dcacheteria.repo=false "-Dcacheteria.dir=$work/$store" \
    "-Dmaven.ext.class.path=$root/maven-extension/target/cacheteria-maven-extension-0.1.0-SNAPSHOT.jar" \
    clean compile "$@" > "$log.log" 2>&1
}
build cold one
grep -F '[cacheteria] 0 hits, 1 misses' cold.log
cp target/classes/Value.class original.class
daemon --status > first.status
build disabled one -Dcacheteria.enabled=false
if grep -Fq '[cacheteria] HIT' disabled.log; then exit 1; fi
build fresh two
grep -F '[cacheteria] 0 hits, 1 misses' fresh.log
printf 'invalid java\n' > src/main/java/Value.java
if build broken one; then exit 1; fi
grep -q 'COMPILATION ERROR' broken.log
printf 'public class Value { public int n() {return 1;} }\n' > src/main/java/Value.java
build warm one
grep -F '[cacheteria] 1 hits, 0 misses' warm.log
cmp original.class target/classes/Value.class
daemon --status > last.status
first=$(awk '/Idle|Busy/{print $1}' first.status)
test -n "$first" && test "$first" = "$(awk '/Idle|Busy/{print $1}' last.status)"
