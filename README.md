# music-app

Music Player 是用 Rust、Slint 和 libmpv 构建的本地优先音乐播放器。Windows 和 Android 共用同一套曲库和播放功能。首次打开只有本地音乐，其他音乐源按需安装，宿主通过 QuickJS 运行独立的 JavaScript 插件。

## 下载安装

| 平台 | 最新正式包 | 使用方式 |
| --- | --- | --- |
| Windows x64 | [下载单文件 EXE](https://github.com/zacharyzj/music-app/releases/download/plugins-v0.2.31/MusicPlayer-windows-x64-0.2.31.exe) | 双击运行。首次启动时会将内置的 libmpv 释放到当前用户的缓存目录，后续启动复用同一份 DLL。 |
| Windows x64 便携目录 | [下载 ZIP](https://github.com/zacharyzj/music-app/releases/download/plugins-v0.2.31/MusicPlayer-windows-x64-0.2.31.zip) | 完整解压后运行 `music-app.exe`。`mpv-2.dll` 和使用文档已放在同一包内。 |
| Android 8.0 及以上，ARM64 | [下载 APK](https://github.com/zacharyzj/music-app/releases/download/plugins-v0.2.31/MusicPlayer-android-arm64-v8a-0.2.31.apk) | 打开 APK，按系统提示安装。已有正式版可直接覆盖升级。 |

播放器会在启动时检查 GitHub 正式版。也可以到「设置与插件 → 播放器更新」手动检查。「下载新版」会打开适合当前系统和架构的附件，缺少对应附件时会打开发布页。Windows 用户退出旧播放器后即可换用新文件。[所有版本](https://github.com/zacharyzj/music-app/releases)

## 第一次使用

1. **添加本地音乐。** Windows 在「设置与插件 → 音乐与外观」选择「添加音乐目录」，播放器会扫描歌曲标签、封面和同名 `.lrc` 歌词。Android 点顶部的 ＋ 或「导入音乐」，可以多选音频文件，所选文件会复制到应用曲库。
2. **播放一首歌。** 桌面列表双击歌名，手机列表轻点歌名。歌曲旁的 ＋ 默认加入播放队列。在「设置与插件 → 本地歌单」选择一个歌单后，本地歌曲的 ＋ 会加入选中的歌单。
3. **添加在线音乐。** 桌面打开「设置与插件」，手机点右上角齿轮。进入「音乐源插件 → 在线插件」，点「安装」，再回到插件卡片点「启用」。已启用的卡片会高亮，可在音乐源菜单切换。已有插件在在线列表中显示「更新」时可直接升级。

也可通过「导入本地 ZIP」安装 `.ypm.zip`，或在「在线插件」粘贴 HTTPS 插件索引或插件 ZIP 地址。插件更新保留账号数据，网络权限扩大时需要重新启用。卸载会删除该源保存在本机的账号数据。[默认插件索引](https://github.com/zacharyzj/music-app/releases/latest/download/plugins.json)

## 音乐源

| 插件 | 可用功能 | 登录与下载 |
| --- | --- | --- |
| 网易云音乐 | 搜索歌曲、歌单、专辑和歌手，查看歌词、排行榜和推荐。登录后可打开每日推荐、喜欢的歌曲、我的歌单和云盘。 | 完整下载和音质取决于账号权限。1.4.0 起支持上传云盘。 |
| 哔哩哔哩 | 浏览全站推荐和搜索视频，点封面观看，也可以只听音频。支持追番、追剧、选集和浏览收藏夹。 | 游客可刷推荐和搜索。扫码后读取个人列表，可播放内容和画质取决于账号与视频。 |
| QQ 音乐 | 搜索歌曲、专辑、歌手和歌单，查看详情与歌词。登录后可读取喜欢的歌曲和我的歌单，也可按歌单编号或完整分享链接导入本地歌单。 | 登录弹窗可切换 QQ / 微信扫码；播放地址按当前账号权限获取，插件未开放下载。 |
| 汽水音乐 | 支持听歌模式、探索电台及实时推荐歌单，显示账号昵称与头像、喜欢的音乐、我的歌单和账号歌单曲目，曲目行显示红心并支持喜欢/取消喜欢；通过分享链接或 ID 收听公开音频、查看同步歌词和导入公开歌单。 | 已通过官方登录模块验证扫码授权与加密保存；播放器内置的纯 HTTP 扫码仍在调试。当前播放使用分享页开放的音频，会员曲仍可能只有试听片段，尚未接入会员完整播放。 |
| 24bit 无损音乐 | 按歌名或歌手搜索两个游客曲库，收听歌曲页的公开音轨。 | 下载时核对站点当次游客额度。 |
| Audius 音乐 | 搜索独立音乐、翻唱和其他作品，支持简繁体歌名。 | 发布者向游客开放完整下载的作品可以保存。 |
| Incompetech 开放音乐 | 按曲名、乐器或作者搜索 Kevin MacLeod 的作品。 | 可免登录下载 MP3。文件旁的 `.attribution.txt` 保存作者、作品页和 CC BY 4.0 许可链接。 |

Windows 可直接用手机扫码。Android 登录网易云、哔哩哔哩或汽水音乐时，会尝试打开对应的官方 App，返回后自动检查登录结果；也可截屏后用官方 App 的「扫一扫」从相册识别。汽水已通过独立的官方登录模块完成真实扫码、加密导入和账号读取，浏览器登录模块尚未接入播放器内置扫码；Android 的跳转入口已接入，完整登录尚未实机验收。QQ 音乐登录可在弹窗切换 QQ 和微信；Android 上先截屏，再点「打开 QQ」或「打开微信」，从扫一扫相册识别并确认，返回播放器后自动检查。两端均支持取消、二维码过期重试和退出账号；登录失败或取消保留原账号。QQ / 微信登录方式切换及 JPEG 二维码显示需要主程序 0.2.24 或更新版本。

## 搜索、歌单与下载

桌面端可右键点击歌曲行，选择「查看歌曲详情」，或在「加入本地歌单」子菜单中选择已有歌单或「创建新歌单并加入」。歌曲详情显示歌手、专辑、时长与来源。加入本地歌单会保留原来源信息，重复添加不会产生重复曲目。右键点击本地曲目可打开音频文件所在的文件夹。右键点击本地歌单或侧栏的「本地歌单」，可打开存放歌单数据库的文件夹。

汽水音乐 1.5.0 配合主程序 0.2.25，可显示账号头像，并在音乐空间进入「听歌模式」：熟悉、新鲜、场景模式和探索电台均读取官方推荐，支持继续加载。常用模式之外，可点「全部听歌模式」查看其他场景。

- **跨源搜索。** 在「本地音乐 → 歌曲」搜索，先查本地曲库。没有匹配时，同时查询支持该搜索类型的已启用插件，各源结果陆续出现。可按来源筛选。「仅看免登录可下载」只显示来源确认向游客提供完整下载的曲目。
- **管理下载。** 点击歌曲行的下载图标。支持多档下载音质的来源会先让你选择音质，网易云插件 1.4.1 起支持标准、高音质、无损和 Hi-Res。「下载队列」显示进度和所选音质。等待任务可移除，失败任务可按原音质重试。重启会重新获取地址，从头下载未完成的任务。成功后歌曲自动加入本地曲库，可离线播放。
- **导入歌单。** 在「本地音乐」点「导入歌单」，或在来源歌单页点「导入到本地歌单」。选一个已启用且支持歌单的插件，填写歌单 ID 或该插件支持的分享链接，再选择新建或追加到已有歌单。支持「我的歌单」的插件也可从账号中选取。遇到下架歌曲时，可保留原条目，或查询其他已启用来源，逐首试听并选用替代版本。
- **查找与换源。** 每首导入的歌都保留来源。插件停用时，对应条目置灰，重新启用即可恢复。本地歌单和本地「喜欢的歌曲」可按歌名、歌手、专辑及来源筛选。「全部来源」包括无源歌曲，也可单选「仅看无源」。点无源歌曲或任意歌曲的详情图标，可更改搜索词、按来源查找并试听版本。点勾保存后回到歌单。
- **本地收藏。** 在本地歌单点爱心会更新本地「喜欢的歌曲」。换源只修改当前本地列表中的记录，来源歌单仍保留原有内容。
- **上传网易云云盘。** 启用网易云插件并登录后，可在本地歌单、喜欢的歌曲或播放队列点云朵上箭头，批量上传列表。已有本地文件会直接上传，其他歌曲按原插件的账号下载权限临时取回。上传面板逐首显示结果，可在当前歌曲完成后停止。

## 看哔哩哔哩视频

启用 **哔哩哔哩 1.3.0** 后切换到这个来源。桌面从侧栏选栏目，手机从顶部切换。「为你推荐」显示各分区视频，点「换一批」刷新，向下滚动自动加载更多。原有的音乐现场、翻唱和游戏原声在「音乐」里。

点「扫码登录」后，用「追番」「追剧」打开选集页。点「最新优先」从最近更新的集数开始浏览。有观看记录时，点「上次看到」可将那一集排到最前面。此功能只读取 B 站的集数记录。打开「收藏」可以浏览自己创建的收藏夹和其中的视频。

点封面直接观看，点「返回列表」保留当前浏览位置并继续播放声音。点卡片下方的扬声器只听音频，点 ＋ 加入队列。桌面端还可以点视频图标打开独立窗口。旧版播放器可通过侧栏使用新版插件的列表，视频卡片和自动加载需要同步更新播放器。

## 播放、歌词与音效

底部模式按钮依次切换顺序播放、列表循环、单曲循环和随机播放。在网易云账号自己的「喜欢的歌曲」歌单里，再切一次可进入**心动模式**，在收藏歌曲之间穿插网易云推荐。底部歌词按钮随来源切换，普通歌曲打开歌词，哔哩哔哩曲目则从当前进度进入视频页，关闭画面后可继续听音频。桌面端也可从歌曲行或队列的「看视频」图标打开独立窗口。

「设置与插件 → 播放与音效」提供可选的**响度均衡**。混播时逐曲调整。从专辑页开始顺序播放或列表循环时，整张专辑使用同一增益，保留曲间强弱。播放器优先读取已有响度数据，缺少时用 libmpv 静音分析。EQ 支持手动选择曲风预设或调节低、中、高三段（±9 dB），每个输出设备单独保存。

歌词页、Windows 任务栏和悬浮播放条同步逐字高亮，歌词页自动跟随当前句，迷你条的长句会横向移动以保持当前文字可见。带逐字时间的增强 LRC 优先按时间标记推进；普通 LRC 按相邻句的时间区间估算句内进度。暂停保留高亮位置，跳转进度后重新定位。任务栏与悬浮条的歌词使用常规字重。

播放器会记住上次的音乐源、页面、歌单、队列、曲目和进度，也保存音量、静音、视频倍速和首选画质。退出时正在播放的曲目会从原位置继续，已暂停的曲目保留暂停状态。

- **Windows** 支持调节窗口大小、跨 DPI 及横竖屏拖动。标题栏跟随深浅主题。「设置与插件 → 音乐与外观 → 迷你播放条」显示封面、歌曲、歌词和播放/喜欢控制。可选「桌面悬浮」或「任务栏内嵌」：0.2.26 修复内嵌显示，按住左侧把手或歌曲/歌词区域可在任务栏空白区域调整位置，避开图标和通知区，并按屏幕保存位置；内嵌条随主窗口切换任务栏，副屏未开启任务栏时使用已有任务栏。内嵌背景透明，文字跟随任务栏深浅主题；悬浮条采用圆角窗口，只能按住左侧把手拖动，可跨屏移动、覆盖任务栏，靠近任务栏时对齐上下沿，高度随所在屏幕的任务栏调整。悬浮与内嵌默认宽度分别为 420 和 360 逻辑像素，长歌名省略显示，播放/暂停按钮使用灰色圆形底色，切歌和喜欢按钮使用透明底色；拖动把手与关闭按钮仅在鼠标移入播放条时显示。空位不足时内嵌条自动收起，可切换悬浮样式。点击封面返回主窗口。启用系统托盘后，悬停显示歌曲，右键菜单可控制播放。「音乐与外观 → 关闭窗口时」可选择退出或隐藏到系统托盘，隐藏后继续播放和下载。
- **Android** 可通过系统媒体控件暂停、继续和切歌。手机优先使用系统字体显示歌名与歌词，随包的精简备用字库补足界面用字。

### 桌面播放栏快捷键

悬停在播放栏按钮上可查看功能和快捷键。以下快捷键在播放器窗口内生效，编辑输入框时保留文字编辑操作。

| 操作 | 快捷键 | 操作 | 快捷键 |
| --- | --- | --- | --- |
| 播放 / 暂停 | 空格或 F7 | 打开 / 关闭播放列表 | Ctrl + P |
| 上一首 / 下一首 | Ctrl + ← / →，下一首也可用 F8 | 打开 / 关闭歌词或视频页 | Ctrl + L |
| 后退 / 前进 5 秒 | Shift + ← / → | 静音 / 恢复 | Ctrl + M |
| 切换播放模式 | Ctrl + R | 调低 / 调高音量 10 个百分点 | Ctrl + ↓ / ↑ |
| 切换随机播放 | Ctrl + S | 喜欢 / 取消喜欢当前歌曲 | Ctrl + D |

## 数据与升级

Windows 默认数据目录为 `%APPDATA%/music-api/MusicPlayer/data`，可用 `MUSIC_API_DATA_DIR` 指向其他位置。下载的音乐保存在该目录的 `downloads` 子目录。曲库、歌单、队列和偏好保存在 SQLite，插件账号数据按来源加密，密钥由系统凭据服务或 Android Keystore 保护。历史数据目录名和 `MUSIC_API_*` 环境变量继续兼容已有安装。

从 0.1.x 升级时，直接导入同 ID 的新版网易云 JS 插件即可沿用已有账号和音质设置。旧版 WASM 源码保留在仓库中供查阅，当前播放器加载 JS 插件。

## 开发与构建

### Windows

安装 Rust 和 MSVC C++ 工具链。仓库固定 Rust 1.99.0，QuickJS 通过 Rust 依赖构建。可从源码启动本地播放器。

```powershell
git clone https://github.com/zacharyzj/music-app.git
cd music-app
./scripts/get-mpv.ps1
cargo xtask plugin
$env:MUSIC_API_MPV = "$PWD/dist/native/mpv-2.dll"
cargo run -p music-app --locked
```

`get-mpv.ps1` 下载固定版本的 libmpv 并校验 SHA-256。运行下面的命令，可在 `dist/` 生成单文件 EXE、便携目录与 ZIP、每个来源独立的 `.ypm.zip` 以及 `plugins.json`。

```powershell
./scripts/build-windows.ps1 -OutputName MusicPlayer-windows-x64-0.2.24
```

`-Debug` 可生成调试包。打包成功后才清理旧的 Windows 产物，并保留 `dist/native/mpv-2.dll` 和 `dist/android/`。被运行中的播放器占用的旧文件或目录会留到下次成功打包时清理，同名产物被占用时使用带序号的新名称。

未签名的 EXE 在下载或跨机器复制后会被 SmartScreen 拦截，显示“Windows 已保护你的电脑”。要生成签名包，给打包机提供 `signtool` 和证书：设置 `MUSIC_SIGN_PFX`（PFX 路径）与 `MUSIC_SIGN_PASSWORD`，或设置 `MUSIC_SIGN_THUMBPRINT`（证书存储中的指纹）。脚本会对便携 `music-app.exe` 和追加了载荷的单文件 EXE 签名并校验，可用 `MUSIC_SIGN_TIMESTAMP_URL` 覆盖默认时间戳服务；未设置这些变量时构建行为不变。

排查播放失败时，把 `MUSIC_API_MPV_LOG` 指向日志路径后再启动（例如 `$env:MUSIC_API_MPV_LOG="$env:LOCALAPPDATA\MusicPlayer\mpv.log"`），mpv 会输出详细日志。每次加载失败还会把时间、失败地址和 mpv 原因追加到 `%LOCALAPPDATA%\MusicPlayer\player.log`，文件超过 256 KB 时自动重建。

### Android

构建 ARM64 正式包需要 Python 3.11+、JDK 21、Android SDK Platform 36、Build Tools 36.0.0、NDK 30.0.16248370 和主机 libclang。设置 `ANDROID_HOME`、`ANDROID_NDK_HOME` 和 `JAVA_HOME`，需要时用 `LIBCLANG_PATH` 指向 libclang 所在目录。

```sh
rustup target add aarch64-linux-android
python scripts/build-android.py
```

脚本从 `MUSIC_ANDROID_KEYSTORE` 和 `MUSIC_ANDROID_STORE_PASSWORD` 读取签名配置，默认别名为 `music-player`。可用 `MUSIC_ANDROID_KEY_ALIAS` 和 `MUSIC_ANDROID_KEY_PASSWORD` 指定其他别名或独立密码。覆盖升级须沿用同一签名证书。脚本按 Cargo 版本生成 versionCode，验证 libmpv、APK 对齐和签名，输出到 `dist/android/`。维护 Android 备用字库时，安装 Python 包 `fonttools` 后运行 `python scripts/subset-android-font.py --check` 检查界面用字。

### 验证与项目结构

播放器正式版在同一条 GitHub Release 提供同版本的 Windows 单文件 EXE、便携 ZIP 和已签名的 Android ARM64 APK。同时发布音乐源时，将该标签下的插件包和 `plugins.json` 一起上传，供播放器内的「在线插件」读取。

在 Windows 上完成前述构建和 Android 正式签名配置后，可在干净的 `main` 分支运行自动发布脚本。它按 `Cargo.toml` 中的版本递增补丁号，同步 Cargo 锁文件和下载链接，执行检查、构建、推送，然后校验附件并发布 GitHub Release。GitHub 身份从 `GH_TOKEN` 或 Git Credential Manager 读取。

```powershell
python scripts/release.py --dry-run
python scripts/release.py --notes-file build/release-notes.md
```

可用 `--bump minor` 或 `--bump major` 调整递增级别，省略 `--notes-file` 时由 GitHub 生成发布说明。脚本创建版本提交后，如果构建或上传中断，在该提交上运行 `python scripts/release.py --resume`。如果草稿尚未创建，可同时传回原来的 `--notes-file`。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo xtask plugin
```

普通测试使用受控 HTTP 响应。联网诊断可运行 `cargo xtask probe 晴天 --play` 检查搜索和短时播放，也可指定 `--source qishui` 等插件 ID。有网易云登录状态的 Windows 用户可用 `cargo xtask probe-account "$env:APPDATA/music-api/MusicPlayer/data"` 检查账号分页，诊断使用临时副本。

| 路径 | 职责 |
| --- | --- |
| [crates/app](crates/app) | Slint 界面、导航、后台任务及平台集成 |
| [crates/core](crates/core) · [crates/library](crates/library) | 来源与队列模型、LRC、SQLite、标签索引和本地歌单 |
| [crates/player](crates/player) | 加载 libmpv，控制音视频播放、视频画面和音效 |
| [crates/plugin-host](crates/plugin-host) · [plugins](plugins) | QuickJS 宿主、访问权限、加密存储和各音乐源的 JS 源码 |
| [xtask](xtask) · [scripts](scripts) · [android](android) | 插件打包与探测、双端打包、Android 文件选择器和媒体服务 |

macOS、Linux 配置了桌面 CI，开发运行时分别加载 `libmpv.2.dylib`、`libmpv.so.2`。可用 `MUSIC_API_MPV` 显式指定库路径。`.ref/` 仅供本地参考，生成产物、数据库及账号文件由 Git 忽略。源码仓库提交 [Cargo.lock](Cargo.lock) 固定依赖，并用 [rust-toolchain.toml](rust-toolchain.toml) 固定工具链。插件开发、验收和依赖授权另见[插件协议](docs/plugins.md)、[验收记录](docs/validation.md)和[第三方授权说明](THIRD_PARTY_NOTICES.md)。
