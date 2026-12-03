# Windows 产物体积

单文件 `dist/MusicPlayer-windows-x64-<version>.exe` 由两部分组成：程序本体（PE 文件）
后面追加一个 ZIP。运行时 [`crates/player/src/portable.rs`](../crates/player/src/portable.rs)
从自身尾部读取该 ZIP，解压到缓存目录、按 SHA-256 校验后加载 libmpv。

当前 0.2.31 实测：

| 组成 | 大小 |
| --- | --- |
| `music-app.exe` 本体 | 32.09 MB |
| ZIP 内 LZMA 压缩的 `mpv-2.dll` | 33.26 MB |
| **单文件产物合计** | **65.36 MB** |

优化前是 78.46 MB（本体 32.02 MB + deflate 压缩的载荷 46.44 MB），下降 13.1 MB（−17%）。
`mpv-2.dll` 原始大小 116.15 MB，体积由上游 shinchiro 构建决定，本项目不做裁剪。

## 已采用：载荷改用 LZMA

ZIP 由本项目自己读，压缩算法可自选。同一份 116.15 MB 的 `mpv-2.dll` 实测：

| 算法 | 压缩后 |
| --- | --- |
| deflate level 6（原来） | 45.22 MB |
| deflate level 9 | 45.06 MB |
| **LZMA preset 6（现在）** | **33.26 MB** |
| LZMA preset 9e | 32.12 MB |

没有选 preset 9e：只多省 1.1 MB，但字典从 8 MB 涨到 64 MB，首次解压的内存峰值不值得。

实现分两半：

- **打包**：`scripts/build-windows.ps1` 先调用 [`scripts/compress-payload.py`](../scripts/compress-payload.py)
  把 DLL 压成 `.lzma`（LZMA-alone 容器），再用 .NET `ZipArchive` 以 `NoCompression`
  存进 ZIP。**因此打包机现在需要 Python**（`release.py` 本来就要求 Python）。
- **运行时**：`portable.rs` 用 `zip` 读出该条目，再交给纯 Rust 的 `lzma-rs` 解码。

解包结果按 SHA-256 校验，解出来的 DLL 与 `dist/native/mpv-2.dll` 逐字节相同，
所以这项改动不影响播放行为，只影响下载体积和首次解包耗时（约 2–4 秒，之后命中缓存）。

这里刻意没有用 `zip` crate 自带的 `lzma` 特性：它对标准 ZIP method 14 的头部
（4 字节 version+props 长度）解析不对，读 Python/7-Zip 产出的 LZMA 条目会报
`LZ distance … is beyond output size …`。所以载荷以 **Stored** 条目存放，由
`lzma-rs` 直接解码，绕开 zip-rs 的 LZMA 读取。

`xz2`（liblzma）也被排除了：它的 C 构建在本机 MSVC 上失败
（`cl: 命令行 error D8050 … 无法执行 c1.dll`），而 `lzma-rs` 是纯 Rust，不引入 C 构建。

## 已回退：release profile 体积优化

曾经把 `[profile.release]` 从 `lto = "thin"` 改成 `lto = "fat"` + `codegen-units = 1`
并加上 `panic = "abort"`，实测能把本体从 32.02 MB 压到 20.92 MB（单文件 54.19 MB）。
2026-12-02 用户报告托盘图标不显示、在线播放报 `loading failed` 之后已全部回退，
优先保证行为与 0.2.31 已知可用版本一致。回退后本体回到 32.09 MB。

保留当时的实测数据，将来要重新尝试可以逐项验证：

| 配置 | `music-app.exe` | `.text` | `.rdata` | `.pdata` |
| --- | --- | --- | --- | --- |
| `lto = "thin"`（现状） | 32.02 MB | 23.36 MB | 9.10 MB | 0.98 MB |
| `lto = "fat"` + `codegen-units = 1` | 27.79 MB | — | — | — |
| 再加 `panic = "abort"` | 20.92 MB | 16.18 MB | 5.37 MB | 0.28 MB |

两项的语义代价分别是：`panic = "abort"` 取消栈展开（工作线程 panic 会终止整个进程，
仓库内没有 `catch_unwind`）；`lto = "fat"` + `codegen-units = 1` 让 release 构建从约
3 分钟变成 5–7 分钟。`strip` 无需调整：改前改后两个 PE 的 COFF 符号表项均为 0。

## 其他观察

- 本体 `.rdata` 里最大的静态数据是 `icu_segmenter` 分词表（3.04 MB），来自 Slint 的
  文本排版，动不了。SQLite（1.60 MB）和 QuickJS（0.90 MB）同理。
- 便携包 `.zip` 里的 `mpv-2.dll` 由 .NET deflate 压出 48.70 MB，而同一文件 zlib-9
  只要 45.2 MB——`.zip` 这条产物上还有约 3.5 MB 可捡，但要换掉打包写入器。

## 复现测量

```powershell
# 分段统计
$f = 'dist\native\mpv-2.dll'
[IO.File]::ReadAllBytes($f).Length

# 压缩对比（Python 标准库）
python -c "import lzma,zlib;d=open(r'dist\native\mpv-2.dll','rb').read();print(len(zlib.compress(d,6)),len(lzma.compress(d,preset=6)))"

# 逐 crate 归因：生成地址映射表后按符号名归类
cargo rustc -p music-app --bin music-app --release -- -C link-arg=/MAP:$env:TEMP\app.map
```
