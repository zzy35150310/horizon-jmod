#!/usr/bin/env python3
"""把编译好的 horizon.jmod.* 的 .class 文件转成 Rust 源码（loader/src/bridge_classes.rs）。

Rust 加载器不能依赖外部 jar，所以把 Bridge/Host/JavaMod 的字节码直接嵌进原生模组里，
启动时写到 <jmods>/.horizon-jmod/bridge/horizon/jmod/*.class，再加进 JVM 的 classpath。

用法：python3 tools/gen_bridge_rs.py <classes目录> <输出.rs>
"""
import os
import sys

def main():
    if len(sys.argv) != 3:
        print(__doc__)
        sys.exit(2)
    classes_dir, out_path = sys.argv[1], sys.argv[2]
    entries = []
    for root, _dirs, files in os.walk(classes_dir):
        for fn in sorted(files):
            if not fn.endswith(".class"):
                continue
            full = os.path.join(root, fn)
            rel = os.path.relpath(full, classes_dir).replace(os.sep, "/")
            with open(full, "rb") as f:
                entries.append((rel, f.read()))
    entries.sort()

    lines = []
    lines.append("// 这个文件由 tools/gen_bridge_rs.py 自动生成，不要手改。")
    lines.append("// 内容是 Java 桥（horizon.jmod.Bridge / Host / JavaMod）编译出来的字节码。")
    lines.append("")
    lines.append("pub const BRIDGE_CLASS_FILES: &[(&str, &[u8])] = &[")
    for rel, data in entries:
        lines.append('    ("%s", &[' % rel)
        for i in range(0, len(data), 24):
            chunk = data[i:i + 24]
            lines.append("        " + ", ".join("0x%02x" % b for b in chunk) + ",")
        lines.append("    ]),")
    lines.append("];")
    lines.append("")

    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with open(out_path, "w", encoding="utf-8") as f:
        f.write("\n".join(lines))
    total = sum(len(d) for _, d in entries)
    print("生成 %s：%d 个 class，共 %d 字节" % (out_path, len(entries), total))

if __name__ == "__main__":
    main()