#!/bin/bash
# 一键把 Java 模组加载器装进 Horizon：
#   1. ./build_jmod.sh                        编译 Java API 和 jmods/ 里的所有模组
#   2. 把 jmods/*.jar 复制到游戏目录的 jmods/
#   3. 在游戏目录建一个 jdk 软链接（让加载器找得到 JDK）
#   4. 让 Horizon 启动器把 Java 加载器（连同已装的 C 加载器、X 光透视）重新编译进实例
#
# 用法：
#   ./install.sh              重新编译 Java 模组并安装（平时改完 Java 模组用这个）
#   ./install.sh --loader     连 Rust 加载器一起重新编译（改了 loader/ 或 Horizon 更新后用）
#   ./install.sh --loader --install-only-mod ... 也可以不带参数直接跑，默认两者都做
#
# 可以用环境变量指定：
#   HORIZON_INSTANCE   实例名，默认 horizon
#   HORIZON_GAME_DIRS  游戏目录列表（用 ; 分隔），默认同时装到你现在的两个游戏目录
set -e

ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"

INSTANCE="${HORIZON_INSTANCE:-horizon}"
GAME_DIRS="${HORIZON_GAME_DIRS:-$HOME/Downloads/horizon-mc/game;$HOME/Library/Application Support/horizon}"
LAUNCHER="${HORIZON_LAUNCHER:-$HOME/.local/bin/horizon-launcher}"

# ---- 找 JDK ----
find_java_home() {
    if [ -n "$HORIZON_JAVA_HOME" ] && [ -x "$HORIZON_JAVA_HOME/bin/java" ]; then echo "$HORIZON_JAVA_HOME"; return; fi
    if [ -n "$JAVA_HOME" ] && [ -x "$JAVA_HOME/bin/java" ]; then echo "$JAVA_HOME"; return; fi
    for d in "$HOME"/Downloads/horizon-mc/jdk-*/Contents/Home "$HOME"/Downloads/horizon-mc/jdk-*; do
        if [ -x "$d/bin/java" ]; then echo "$d"; return; fi
    done
    if [ "$(uname -s)" = "Darwin" ] && [ -x /usr/libexec/java_home ]; then
        jh="$(/usr/libexec/java_home 2>/dev/null || true)"
        if [ -n "$jh" ] && [ -x "$jh/bin/java" ]; then echo "$jh"; return; fi
    fi
    for d in /opt/homebrew/opt/openjdk*/libexec/openjdk.jdk/Contents/Home /usr/lib/jvm/*; do
        if [ -x "$d/bin/java" ]; then echo "$d"; return; fi
    done
    echo ""
}
JHOME="$(find_java_home)"

# 1) 编译 Java 模组
./build_jmod.sh

# 2) 复制 jar 到每个游戏目录的 jmods/，并给它们建 jdk 软链接
IFS=';' read -r -a DIRS <<< "$GAME_DIRS"
for gd in "${DIRS[@]}"; do
    [ -z "$gd" ] && continue
    mkdir -p "$gd/jmods"
    shopt -s nullglob
    for jar in "$ROOT"/jmods/*.jar; do
        cp "$jar" "$gd/jmods/"
        printf '已复制 %s -> %s/jmods/\n' "$(basename "$jar")" "$gd"
    done
    if [ -n "$JHOME" ] && [ ! -e "$gd/jdk" ]; then
        ln -sfn "$JHOME" "$gd/jdk"
        printf '已链接 JDK：%s/jdk -> %s\n' "$gd" "$JHOME"
    fi
done

# 3) 重新编译原生模组（把已装的其它原生模组也带上，别把 C 加载器和 X 光弄丢）
if [ "$1" = "--loader" ] || [ -z "$1" ]; then
    echo "重新编译 Rust 加载器……"
    STAGE="$ROOT/native-staging"
    rm -rf "$STAGE"
    mkdir -p "$STAGE"
    cp -R "$ROOT/loader" "$STAGE/horizon_jmod"
    INSTALLED="$HOME/Library/Application Support/horizon-launcher/native/installed.checked"
    for other in horizon_cmod horizon_xray; do
        if [ -d "$INSTALLED/$other" ]; then
            cp -R "$INSTALLED/$other" "$STAGE/$other"
        fi
    done
    "$LAUNCHER" native-build "$STAGE" --instance "$INSTANCE" --trust-native-code -v
    rm -rf "$STAGE"
fi

printf '完成。重新打开游戏（或重启离线服）后，日志里搜 [horizon_jmod] 就能看到 Java 模组的输出。\n'