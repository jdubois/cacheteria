#!/usr/bin/env bash
# Exercise opt-in rules with real plugins, not synthetic mojo descriptors.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/cacheteria-plugins.XXXXXX")
echo "Plugin workspace: $work"
export CACHETERIA_DIR="$work/store" CACHETERIA_BIN="$root/engine/target/release/cacheteria"
ext="$root/maven-extension/target/cacheteria-maven-extension-0.1.0-SNAPSHOT.jar"
run() {
  "${MVN:-mvn}" -B -ntp "-Dmaven.ext.class.path=$ext" -Dcacheteria.repo=false "$@"
}
mkdir -p "$work/checks/src/main/java/demo"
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
checks=(clean enforcer:enforce spotless:check checkstyle:check pmd:check -Dcacheteria.checks=true)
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
sed -i.bak 's/\[17,)/[999,)/' pom.xml
if run "${checks[@]}" > version.log 2>&1; then exit 1; fi
grep -q 'RequireJavaVersion' version.log
mv pom.xml.bak pom.xml
printf '// invalid trailing whitespace   \n' >> src/main/java/demo/Example.java
if run "${checks[@]}" > failure.log 2>&1; then exit 1; fi
grep -q 'format violations' failure.log
