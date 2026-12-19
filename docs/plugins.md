# JavaScript 插件协议 v2

0.2.24 起，清单可选声明 `loginMethods: [{"id":"qq","name":"QQ"},{"id":"wechat","name":"微信"}]`。宿主在登录弹窗提供切换按钮，并将所选 ID 传给 `signIn({method})`；未声明时保持单一登录方式。切换会启动新登录尝试，旧尝试的界面回复不会覆盖新尝试。二维码支持有大小和尺寸上限的 PNG 或 JPEG data URL。

QQ 音乐 1.1.0 使用独立的微信二维码及确认轮询，以微信授权码换取音乐账号凭据；加密保存登录类型，后续接口沿用 QQ 或微信对应的账号类型。真实服务已验证两种二维码签发及等待状态，微信真人确认尚未验收。确认后保存、过期换码、拒绝保留原账号及重启读取由离线回归覆盖。接口核对依据为 [QQMusicApi 登录实现](https://github.com/L-1124/QQMusicApi/blob/main/qqmusic_api/modules/login.py)。

汽水音乐 1.4.0 的“为你推荐”读取 `/luna/pc/discover/mix` 的实时歌单与封面，可继续加载并去重；“推荐歌曲”入口读取 `/luna/pc/feed/song-tab`。游客和已登录账号均已真实读取并打开推荐歌单。私有账号接口仍要求有效会话，公开推荐接口可匿名读取，详见[接口核对](qishui-recommendation.md)。

宿主为 `rquickjs 0.14.0`（QuickJS）。在线音乐源独立交付 `.ypm.zip`，不再编译 WASM。网易云源码来自 `.ref/ypm-plugin-netease`，保留 MIT 授权；其 ES 模块直接运行，宿主负责能力接口和应用数据转换。

## 包结构

```text
plugin.json
index.js
client.js
models.js
...其他相对引用的 .js 模块
LICENSE
```

清单使用 YPM 格式：`id`、`name`、`version`、`main`、`permissions.network`、`navigation`、`settings`。见 `plugins/netease-js/plugin.json`。`local` 为保留 ID；只允许小写字母、数字、点、下划线和连字符。`minAppVersion` 属于 YPM 的版本体系，本宿主不据此判断自身版本。

包大小及解压总大小各最多 32 MiB，256 个文件，单文件 4 MiB。拒绝重复文件、路径穿越、符号链接、多个清单。ZIP 不解压至文件系统；ES 模块只能从包内加载 `.js`。安装读取元数据并校验包结构，不执行模块；语法和导出错误会在调用时显示。

更新原子替换 `{id}.ypm.zip`，备份上一包为 `{id}.previous`，保留 KV。首次安装或权限扩大后需在应用中启用。卸载删除插件包、备份及该源加密数据。

## JavaScript 能力

| 能力 | 当前支持 |
|---|---|
| 模块 | `import` / `export`，包内相对引用，持久上下文 |
| 异步 | Promise、微任务、setTimeout / setInterval 和清除定时器 |
| HTTP | `fetch` GET/POST、字符串 body、headers、Response.text/json、Headers.get/getSetCookie；`responseType:"base64"` 配合 Response.base64() 获取图片 |
| 超时 | AbortSignal.timeout；AbortController 的已取消状态检查 |
| 编码 | URLSearchParams 的构造、append/set/toString |
| 存储 | `host.storage.get/set/remove`，JSON 值，按插件 ID 隔离 |
| 加密 | `host.crypto.md5(text)`、`aesEcbEncrypt(key,text)`，AES-128-ECB/PKCS7、大写十六进制 |
| 设置 | `host.setting(key)`，应用当前提供音质选择 |
| 登录提示 | `host.signInPrompt({qr,text})`；qr 可为二维码文本或 `data:image/png;base64,...` 图片 |
| 语言 | `host.language()` 返回 zh-CN，`host.t(text)` 保留中文原文 |

这些是适配接口，不是完整浏览器或 Node.js。没有 DOM、require、原生文件系统、进程或原生扩展。未开放 `host.openURL`、自定义菜单操作、多语言切换及任意设置表单。HTTP 在插件工作线程执行，不阻塞 Slint 主线程；Promise.all 不代表并行网络请求，进行中的阻塞 HTTP 不能由 JS AbortController 即时取消。

## 业务导出

支持 `search`、`suggest`、`home`、`browse`、`album`、`artist`、`playlist`、`playlists`、`removeFromPlaylist`、`liked`、`like`、`savedAlbums`、`saveAlbum`、`recent`、`stream`、`lyrics`、`account`、`signIn`、`signOut`。当插件导出 `removeFromPlaylist({ id, trackIds })` 且 `playlist({ id })` 返回 `mine: true` 时，播放器在歌单行启用「从歌单删除这首歌」并弹出二次确认。

搜索使用 YPM 的 `tracks/albums/artists/playlists`，宿主自动转换为应用中的 Item 和 ResourceKey，ID 保持字符串。源 ID 由应用覆盖，不能冒充其他源。`sections` 展平成列表；分段链接转换为页面按钮。云盘的下一页通过 `browse({page:"cloud:50"})` 等链接访问，不能把它当作 `offset/more` 累加页。

0.2.25 增加 `pages:[{page,name,imageUrl,owner}]` 浏览卡片，点击后调用 `browse({page})`。放在 `sections:[{title,compact,pages}]` 中时保留分组标题，`compact:true` 显示为图标与名称的短按钮，默认显示封面卡片。`account()` 返回的 `imageUrl` 使用插件 `media` 白名单和本地图片缓存，来源切换或退出账号会清除头像。

YPM 的 `signIn()` 可以持续等待扫码。宿主将它适配成应用的 `loginStart` / `loginPoll` / `loginCancel`：保留同一 JS Promise 和定时器，每两秒推进一次，转发二维码和状态，最多八分钟。取消会丢弃上下文，不执行挂起回调，保留原账号；重新登录会新建上下文。退出只重置该插件会话。

QQ 音乐通过 QQ 的二维码、状态轮询、check_sig、OAuth 授权码和 QQLogin 接口换取音乐凭据，只有完整取得 musicid 与 musickey 才原子保存会话。二维码 PNG 由宿主转为 Base64，界面仅接受不超过 256 KiB 的编码和 1024×1024 以内的正方形 PNG。Windows 显示二维码；Android 提供打开手机 QQ 的入口，先截屏再从扫一扫相册识别。QQ 搜索接口使用模块同名请求块，不携带通用 comm，页长为 20，其他 RPC 使用 Web 通用参数。

汽水音乐通过官方 passport 接口创建二维码和轮询登录，二维码内容使用 bff-pc.qishui.com 的 scan_login 页。1.1.1 起以本次扫码会话下发的 sessionid 或 sessionid_ss 作为登录凭据，不再要求 QR 状态同时变为 confirmed；仅 scanned 状态而无凭据时仍等待确认。保留 Passport 下发的安全 Cookie，接收确认后的 3xx 响应，并在同源 api.qishui.com 内最多手动跟随四次登录回调。二次验证、拒绝和错误状态不替换原账号。账号资料来自本次授权响应，后续 account 读取本地加密保存的会话，未调用服务端校验接口。当前媒体仍来自公开分享页，尚未实现 PC track_v2 的请求签名与加密音频播放，扫码登录不会把试听自动升级为会员完整播放。

汽水内置的纯 HTTP 扫码仍会收到错误 7。1.1.2 的轮询和提示改进没有解决服务端拒绝校验。独立验证工具直接调用官方客户端登录模块和浏览器安全 SDK，已完成真人扫码、加密导入与插件读取；该浏览器流程尚未接入播放器内置扫码。脱敏状态可用 `cargo xtask qishui-login-diagnostics <应用数据目录>` 查看，内容不包含 Cookie 值或二维码令牌；`qishui-account-status` 可只读核对已安装插件能否读取加密账号。

汽水 1.2.0 会为默认名称“汽水音乐账号”补充 /luna/pc/me 返回的真实资料，并加密缓存。新增“我的歌单”，从 /luna/pc/user/playlist 读取当前账号歌单，账号歌单详情从 /luna/pc/playlist/detail 分页读取，不再依赖公开分享页的歌单曲目。未登录时公开歌单继续使用分享页，播放仍使用分享页开放的音频。真实昵称、3 个个人歌单及歌单 50+7 首分页已通过接口验证，用户也确认重启后的昵称、歌单和曲目正常，详见 [验收记录](validation.md)。

汽水 1.3.0 把 `type=1` 的喜欢歌单放入“音乐空间 → 喜欢的歌曲”，其他歌单继续在“我的歌单”显示。曲目红心读取当前账号返回的明确状态，缺少状态时读取喜欢列表；缓存按会话隔离并在操作后刷新。`like({id,on})` 使用官方 collection/media 添加或删除接口，随后回读喜欢列表，确认目标状态后才向界面报告成功，不重试写入。已实测读取 57 首收藏的全部红心，并对一首原先未收藏的公开歌曲完成添加、取消与原收藏顺序恢复。连续推荐与模式接口另有[探测记录](qishui-recommendation.md)，尚未接入播放交互。

## 权限与资源

插件可用 `fetch(url, { redirect: "manual" })` 读取 GET 分享短链或 POST OAuth 响应的跳转目标。宿主返回状态、经过网络域名白名单校验的 `Location` 和该响应下发的 Set-Cookie，不跟随跳转，也不向目标转发请求或 Cookie。默认的 `fetch` 仍会拒绝重定向。汽水音乐从链接中读取歌曲或歌单 ID，再向官方分享页请求公开数据。该插件接受页面开放的音频及对应试听歌词，未声明下载能力。

API 请求必须为清单允许的 HTTPS 域名；支持精确域名和 `*.example.com` 子域名规则，默认拒绝重定向，并拒绝含用户信息或非 443 端口的 URL。封面不携带账号 Cookie。可选 `permissions.media` 限定媒体域名；网易云包已声明白名单。普通 YPM 包没有媒体声明时，仅接受域名形式的 HTTPS 地址，拒绝 IP 字面量、localhost 和 `.local`。

每个上下文内存 128 MiB、栈 1 MiB。连续 JS 执行片段约五秒后中断；单次宿主调用总时限六十秒，HTTP 最长二十秒且不超过剩余时限。消息 16 MiB，KV 8 MiB，定时器最多 1024 个。触发执行中断或超时会丢弃上下文。这里使用时间/内存限制，不使用 WASM fuel。

限制不等于独立进程隔离。DNS 解析到私网地址、libmpv 内部重定向及恶意媒体解码不在完整隔离范围内。一般定时器只在插件调用或登录轮询期间推进，不提供常驻后台插件服务。

## 旧数据迁移

继续使用同一系统凭据项及 AES-GCM 文件 `plugin-data/{id}.enc`。网易云原 `cookies/account/quality` 可直接读取，`device` 自动补入 `deviceId`。安装新版应直接覆盖导入，不能先卸载。旧 `.wasm` 不再由应用加载，协议保存在 `legacy/wasm-protocol.md`。

## 网易云心动模式

网易云插件声明 `heartbeat` 能力。登录后，`liked` 和当前用户的固定收藏歌单详情会返回 `heartbeatPlaylistId`。播放器在这两个页面将「心动模式」加到底部播放模式的循环中（随机播放 → 心动模式 → 顺序播放）。播放器沿用当前收藏队列的随机顺序，通过 `heartbeat({ playlistId, currentId, recent, recommendationsOnly: true })` 分批获取推荐，每批最多五首。播放器只插入标有 `heartbeatRecommendation` 的歌单外歌曲，跳过重复和不可用曲目，优先保留用户指定的下一首。推荐请求失败时继续播放收藏。播放仍通过 `stream` 获取授权。

手动点歌会重新打乱收藏并重新请求推荐。自动连播、上一首和下一首沿用本轮顺序。点击模式按钮或按 Ctrl + R 切回顺序播放，Ctrl + S 直接回到随机播放，两者都会移除插入的推荐。旧版播放器未传 `recommendationsOnly` 时，插件仍返回推荐和收藏的混合列表。新版播放器也兼容返回混合列表的旧版插件。

## 联机搜索和下载

插件在 `plugin.json` 的 `capabilities` 数组中声明 `download`，并通过 `permissions.media` 指定音频域名。插件导出 `download({ id })`，成功时返回 `{ url, size?, attribution? }`，失败时抛出可显示的错误。宿主只向此接口请求下载地址，校验 HTTPS 地址、重定向域名、文件长度和音频格式，再保存并索引文件。`attribution` 会随歌曲保存为 UTF-8 文本。

支持选择下载音质的插件可在 `plugin.json` 中声明 `downloadQualities`，可用值为 `standard`、`high`、`lossless` 和 `hires`。宿主调用 `download({ id, quality })` 时会传入用户所选的值。插件应按该值获取完整下载，无可用授权时返回错误。使用默认音质、早期下载队列或为云盘上传获取音频时，宿主省略 `quality`。

`anonymous` 表示该源无需登录。`tracksOnly` 表示本地搜索只在歌曲类型回退到该源。插件可在曲目中返回 `license`，在歌曲行显示许可名称。`searchAliases` 可携带歌名或歌手的其他写法，下载入库后支持按这些写法搜索。

插件清单可声明 `searchPageSize` 为正整数，默认 50。宿主按每个源自己的页长推进搜索偏移。哔哩哔哩使用 20。声明 `readOnly` 可隐藏通用歌曲喜欢操作，同时保留账号登录和独立的视频菜单。

`stream({ id })` 返回 `{ url, referrer? }`。可选的 `referrer` 为音乐源已声明的 HTTPS 来源页，路径支持字母、数字和 `/._-~`。播放器仅对本曲目设置 HTTP Referer。哔哩哔哩用 BV 号对应的视频页或 `ep` 加集号对应的剧集页作为播放来源页。账号会话仅发往 B 站接口。

同时声明 `video` 和 `videoFeed` 的来源使用视频卡片布局。首页、分类和站内搜索返回的 `tracks` 可以点封面观看，`pages` 可以打开下一级 `browse`。宿主按 50 递增 `home` 和 `browse` 的 `offset`。跨源搜索和本地歌单仍使用歌曲列表。

视频来源可在 `browse` 结果中返回 `tabs: [{title, page}]`。宿主按当前页面匹配选中的页签，翻页时忽略 `offset`。每页都需返回相同的页签列表。

声明 `videoMenu` 能力后，`tracks` 和 `pages` 中的条目可用 `videoMenu` 字符串设置卡片三点按钮的提示文字，曲目播放页也用它作为按钮文字。只有显式返回非空 `videoMenu` 的页面卡片才显示按钮。点封面或标题仍会播放视频或打开下一级页面。

打开菜单时，宿主调用 `trackMenu({track:{id}})`，曲目使用原始 `id`，页面卡片使用完整的 `page` 字符串。插件返回 `[{id, title, selected}]`，已选项不可重复提交。用户选择操作后，宿主调用 `menuAction({id, track:{id}})`，外层 `id` 为操作编号。插件应校验目标、账号及操作是否匹配。成功后返回 `{message}`，若作品不再属于当前列表，可返回 `{message, removeFromPage:true}`。宿主按来源和完整的页面键移除对应卡片，必要时重新加载末页以补齐分页。

哔哩哔哩的首页读取全站推荐。登录后，`bangumi`、`drama`、`favorites` 和 `history` 分别读取追番、追剧、自建收藏夹和播放历史。1.4.1 起支持在追番、追剧的作品卡片上直接更改标记和取消追看。选集页支持按最新集倒序和定位到 B 站提供的上次观看集数。历史记录中的多分 P 视频可使用 `BV号:cid` 定位分 P。插件不上报播放历史，仅在用户选择操作后提交收藏或追看变更。受地区、会员权限或 DRM 限制时，以当前账号获准播放的内容为准。

音乐源可在 `capabilities` 中声明 `video`。用户点击「看视频」时，宿主调用 `stream({ id, video: true })`。音画合一的视频返回 `{ url, referrer? }`，分离的 DASH 流返回 `{ url, audioUrl, referrer? }`，其中 `url` 是画面地址。宿主按同一套媒体域名权限校验两个地址。普通播放继续调用 `stream({ id })` 获取音频。

可选字段 `qualities` 是同一视频可用画面流的列表，每项包含正整数 `height`（如 720）和媒体地址 `url`。各档位须共用同一音轨和时间轴，`url` 顶层字段指定自动档的地址。宿主校验每个地址，只保存用户选定的分辨率。首选档位缺失时，播放器优先使用较低的可用档位。省略 `qualities` 的旧插件仍可使用进度条和倍速。

曲目可以返回可选的布尔字段 `downloadable`。`false` 会在歌曲行显示「未开放下载」，`true` 允许点击下载。省略字段会沿用原来的行为，由插件在点击时判断。插件仍应在导出 `download({ id })` 时核对最新权限，播放权限另由曲目的 `unavailable` 控制。免登录筛选同时要求插件声明 `anonymous`、`download` 和媒体域名，并由曲目明确返回 `downloadable: true`。

不同插件的搜索在独立线程返回，同一插件的调用串行复用一个 QuickJS 会话。宿主按来源分别翻页。下载任务轮到执行或重试时才调用 `download` 获取最新地址。

网易云插件通过 `cloudUpload` 能力提供云盘上传。宿主在原插件会话中确认账号，按文件 MD5 申请上传凭证，再提交歌曲信息。文件传输由宿主直接发往网易云 NOS。导入曲目缺少本地副本时，宿主调用该来源的 `download({ id })` 获取本次下载授权。

`host.mediaAllowed(url)` 按当前插件的媒体域名声明检查 HTTPS 地址，插件可以用它从源提供的镜像中选择可用地址。

## 在线目录与发布

在「设置与插件 → 在线插件」可以读取 HTTPS JSON 索引，或直接输入单个插件 ZIP 地址。官方目录使用 [GitHub Release 的稳定下载地址](https://github.com/zacharyzj/music-app/releases/latest/download/plugins.json)。从索引安装时，程序校验 ZIP 的 SHA-256，以及包内清单的 ID、版本、API 和媒体域名。导入成功后，与本地 ZIP 使用同一套启停和更新流程。

`cargo xtask plugin` 在 `dist/` 生成七个独立插件包和 `plugins.json`。索引根对象含 `schema: 1` 和 `plugins` 数组。每条记录含 `id`、`name`、`version`、`description`、`url`、`sha256`、`network` 和 `media`。发布包使用带版本的绝对地址。自托管索引也可使用相对于索引的地址。

维护者推送 `plugins-v*` 标签会触发 `.github/workflows/publish-plugins.yml`，自动构建包并在同名 GitHub Release 上传索引与插件。播放器使用公开 HTTPS 下载地址，无需登录 GitHub。

### 播放响度

音乐源的 `stream` 结果可选返回 `gain`、`peak`、`albumGain` 和 `albumPeak`。增益使用 dB，峰值使用线性幅度（1.0 对应 0 dBFS）。来源未提供的字段直接省略。播放器根据队列选择单曲或专辑增益，关闭响度均衡时沿用原音量。
