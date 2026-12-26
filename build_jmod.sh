#!/bin/bash
# 编译 Java 这边的东西：
#   1. horizon.jmod 的 API（JavaMod / Host / Bridge）-> horizon-jmod-api.jar
#   2. jmods/*/*.java（每个 Java 模组）           -> jmods/<名字>.jar
#   3. 把 API 字节码嵌进 Rust 加载器（loader/src/bridge_classes.rs）
#
# 用法：
#   ./build_jmod.sh            编译全部
#   ./build_jmod.sh hello      只重新打包 jmods/hello
set -e

ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"

# ---- 找 JDK（javac / jar / java 都要用）----
find_java_home() {
    if [ -n "$HORIZON_JAVA_HOME" ] && [ -x "$HORIZON_JAVA_HOME/bin/javac" ]; then echo "$HORIZON_JAVA_HOME"; return; fi
    if [ -n "$JAVA_HOME" ] && [ -x "$JAVA_HOME/bin/javac" ]; then echo "$JAVA_HOME"; return; fi
    for d in "$HOME"/Downloads/horizon-mc/jdk-*/Contents/Home "$HOME"/Downloads/horizon-mc/jdk-*; do
        if [ -x "$d/bin/javac" ]; then echo "$d"; return; fi
    done
    if [ "$(uname -s)" = "Darwin" ] && [ -x /usr/libexec/java_home ]; then
        jh="$(/usr/libexec/java_home 2>/dev/null || true)"
        if [ -n "$jh" ] && [ -x "$jh/bin/javac" ]; then echo "$jh"; return; fi
    fi
    for d in /opt/homebrew/opt/openjdk*/libexec/openjdk.jdk/Contents/Home /usr/lib/jvm/*; do
        if [ -x "$d/bin/javac" ]; then echo "$d"; return; fi
    done
    echo ""
}
JHOME="$(find_java_home)"
if [ -z "$JHOME" ]; then
    echo "找不到 JDK（javac）。请设置环境变量 HORIZON_JAVA_HOME 指向 JDK 目录。"
    exit 1
fi
JAVAC="$JHOME/bin/javac"
JAR="$JHOME/bin/jar"
echo "使用 JDK：$JHOME"

mkdir -p "$ROOT/build/api" "$ROOT/build/jmods"

# ---- 1. 编译 API ----
echo "编译 Java API……"
"$JAVAC" --release 17 -encoding UTF-8 -d "$ROOT/build/api" "$ROOT"/api/horizon/jmod/*.java
"$JAR" --create --file "$ROOT/horizon-jmod-api.jar" -C "$ROOT/build/api" .
echo "已生成 $ROOT/horizon-jmod-api.jar"

# ---- 3. 重新生成 Rust 里嵌的字节码 ----
python3 "$ROOT/tools/gen_bridge_rs.py" "$ROOT/build/api" "$ROOT/loader/src/bridge_classes.rs"

# ---- 2. 编译 Java 模组 ----
build_mod() {
    local dir="$1"
    local name manifest out
    name="$(basename "$dir")"
    out="$ROOT/jmods/${name}.jar"
    echo "编译 Java 模组：$name"
    rm -rf "$ROOT/build/jmods/$name"
    mkdir -p "$ROOT/build/jmods/$name"
    "$JAVAC" --release 17 -encoding UTF-8 -cp "$ROOT/horizon-jmod-api.jar" \
        -d "$ROOT/build/jmods/$name" "$dir"/*.java
    # 入口类：优先看 jmods/<名字>/entry.txt（第一行是完整类名），否则用同一目录里实现 JavaMod 的类名
    local entry=""
    if [ -f "$dir/entry.txt" ]; then
        entry="$(head -n 1 "$dir/entry.txt" | tr -d '\r' | xargs)"
    fi
    if [ -z "$entry" ]; then
        entry="$(basename "$(ls "$dir"/*.java | head -n 1)" .java)"
    fi
    local title version
    title="$name"
    version="0.1.0"
    [ -f "$dir/name.txt" ] && title="$(head -n 1 "$dir/name.txt" | tr -d '\r' | xargs)"
    [ -f "$dir/version.txt" ] && version="$(head -n 1 "$dir/version.txt" | tr -d '\r' | xargs)"
    manifest="$ROOT/build/manifest-${name}.txt"
    printf 'Manifest-Version: 1.0\nHorizon-JMod: %s\nImplementation-Title: %s\nImplementation-Version: %s\n\n' \
        "$entry" "$title" "$version" > "$manifest"
    "$JAR" --create --file "$out" --manifest "$manifest" -C "$ROOT/build/jmods/$name" .
    printf '已打包：%s（入口类 %s）\n' "$out" "$entry"
}

if [ -n "$1" ]; then
    if [ ! -d "$ROOT/jmods/$1" ]; then echo "找不到 jmods/$1"; exit 1; fi
    build_mod "$ROOT/jmods/$1"
else
    shopt -s nullglob
    for dir in "$ROOT"/jmods/*/; do
        dir="${dir%/}"
        if ls "$dir"/*.java >/dev/null 2>&1; then
            build_mod "$dir"
        fi
    done
fi

echo "Java 这边编译完成。"