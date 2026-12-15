#!/usr/bin/env bash
# Use only public downloads, not the extension installed by the setup action.
set -euo pipefail

work=$(mktemp -d "${RUNNER_TEMP:-/tmp}/cacheteria-consumer.XXXXXX")
cd "$work"
export CACHETERIA_BIN="$work/cacheteria-linux-x64" CACHETERIA_DIR="$work/store"
for file in cacheteria-linux-x64 cacheteria-maven-extension.jar COMMIT SHA256SUMS; do
  curl -fsSL --retry 3 -o "$file" "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/releases/download/v$VERSION/$file"
done
sha256sum -c --ignore-missing SHA256SUMS
test "$(cat COMMIT)" = "$REVISION"
chmod +x "$CACHETERIA_BIN"
"$CACHETERIA_BIN" --version | grep -Fx "cacheteria $VERSION"

artifact="com/julien-dubois/cacheteria/cacheteria-maven-extension/$VERSION/cacheteria-maven-extension-$VERSION.jar"
# Central can return PUBLISHED before the artifact is available on the CDN.
curl -fsSL --retry 30 --retry-all-errors --retry-delay 10 --max-time 20 \
  "https://repo.maven.apache.org/maven2/$artifact" -o central.jar
cmp central.jar cacheteria-maven-extension.jar

mkdir -p consumer/src/main/java
cd consumer
cat > pom.xml <<'EOF'
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>demo</groupId><artifactId>consumer</artifactId><version>1</version>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.outputTimestamp>2025-01-01T00:00:00Z</project.build.outputTimestamp>
  </properties>
  <build><plugins>
    <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
    <plugin><artifactId>maven-jar-plugin</artifactId><version>3.4.2</version></plugin>
  </plugins></build>
</project>
EOF
echo 'public class Example { public static int value() { return 42; } }' > src/main/java/Example.java
"$CACHETERIA_BIN" init
"$CACHETERIA_BIN" doctor
build=(mvn -B -ntp "-Dmaven.repo.local=$work/repository" -Dcacheteria.repo=false clean verify)
"${build[@]}" -Dcacheteria.enabled=false
cmp "$work/repository/$artifact" "$work/central.jar"
cp target/consumer-1.jar "$work/reference.jar"
"${build[@]}" | tee cold.log
grep -F '[cacheteria] MISS consumer compiler:compile' cold.log
cmp target/consumer-1.jar "$work/reference.jar"
"${build[@]}" | tee warm.log
grep -F '[cacheteria] HIT  consumer compiler:compile' warm.log
cmp target/consumer-1.jar "$work/reference.jar"
echo "Verified v$VERSION at $REVISION: public downloads, Central resolution and identical uncached, cold and warm JARs." >> "$GITHUB_STEP_SUMMARY"
