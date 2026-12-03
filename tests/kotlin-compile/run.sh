#!/bin/bash
# The Android compile gate: generate an app with `orb compile --shell android` and compile its Kotlin with the generated
# project's own gradle wrapper (`:app:compileDebugKotlin`, offline). Needs no cargo and no native library: the Kotlin
# compile never packages jniLibs. Skips (exit 0) when no Android SDK is named by ANDROID_HOME or ANDROID_SDK_ROOT.
#   run.sh [program.orb|program.lolo]
# ORB names the orb binary (default orb-dev, the local build that carries these templates). JAVA_HOME must be a JDK the
# generated wrapper's gradle runs on (17 to 21); the gradle caches must already hold the project's dependencies.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_ROOT="$(cd "$HERE/../../../.." && pwd)"
PROGRAM="${1:-$RUST_ROOT/test-schemas/07-full-app.orb}"
ORB="${ORB:-orb-dev}"
OUT="${ORB_KOTLIN_COMPILE_OUT:-$RUST_ROOT/target/kotlin-compile/android}"

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [ -z "$SDK" ] || [ ! -d "$SDK/platforms" ]; then
  echo "skip: no Android SDK (set ANDROID_HOME or ANDROID_SDK_ROOT)"
  exit 0
fi
export ANDROID_HOME="$SDK"
[ -n "${JAVA_HOME:-}" ] && [ -x "$JAVA_HOME/bin/java" ] || { echo "JAVA_HOME must name a JDK 17 to 21" >&2; exit 1; }
JAVA_MAJOR="$("$JAVA_HOME/bin/java" -XshowSettings:properties -version 2>&1 | sed -n 's/^ *java.specification.version = //p')"
if [ "$JAVA_MAJOR" -lt 17 ] || [ "$JAVA_MAJOR" -gt 21 ]; then
  echo "JAVA_HOME is Java $JAVA_MAJOR; the generated gradle wrapper runs on 17 to 21" >&2
  exit 1
fi
command -v "$ORB" >/dev/null 2>&1 || { echo "no $ORB on PATH (set ORB)" >&2; exit 1; }
[ -f "$PROGRAM" ] || { echo "no program $PROGRAM" >&2; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT"
"$ORB" compile "$PROGRAM" --shell android --skip-lint -o "$OUT/app" > "$OUT/compile.log" 2>&1 || {
  cat "$OUT/compile.log" >&2
  echo "orb compile failed" >&2
  exit 1
}
for required in gradlew app/build.gradle.kts local.properties; do
  [ -f "$OUT/app/$required" ] || { cat "$OUT/compile.log" >&2; echo "orb compile wrote no $required" >&2; exit 1; }
done

if (cd "$OUT/app" && ./gradlew :app:compileDebugKotlin --offline --no-daemon --console=plain -q) > "$OUT/kotlin.log" 2>&1; then
  echo "ok: the generated Android app compiles ($PROGRAM)"
else
  grep -E "^e: |What went wrong" -A2 "$OUT/kotlin.log" >&2 || cat "$OUT/kotlin.log" >&2
  echo "the generated Android app does not compile: $OUT/kotlin.log" >&2
  exit 1
fi
