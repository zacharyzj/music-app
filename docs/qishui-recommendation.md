# 汽水音乐连续推荐接口核对

2026-12-01 补充：汽水插件 1.5.0 已接入「听歌模式」。常用入口由熟悉、新鲜与 `feed_mode_block` 的前六个场景组成；全部场景保留服务端顺序。探索卡片来自 `POST /luna/pc/discover`，请求体为 `{"first_request":true,"pc_new_discover_request":true}`，从 `resources[].type == "radio"` 读取标题、说明与官方封面。

熟悉/新鲜使用 `feed_preference:{preference_mode:"familiar"|"fresh"}`，场景使用 `feed_preference:{scene_mode_id:整数}`，均不发送 `did_first_use_time`。电台使用 `POST /luna/pc/feed/radio/tracks`，`radio_id` 来自卡片的 `resource_id`，`flow_type` 来自卡片链接，后续页原样传递 `next_cursor`。账号/游客均已验证四类入口及第二批曲目。参照来源为[接口实测附录 A5](https://github.com/qile222/mygo-music-qishui/blob/main/docs/API.md#附录-a5pc-听歌模式--发现2026-11-10-实测匿名或-cookie-均可)，上线行为以本次官方接口实测为准。

2026-11-30，在 Windows 使用当前已授权的汽水账号，只读验证了客户端推荐接口。未提交喜欢操作，未将推荐条目上报为已收听。

## 连续歌曲推荐

`POST https://api.qishui.com/luna/pc/feed/song-tab`

请求使用 PC 公共参数、`aid=386088`、当前会话 Cookie 与 JSON body。本次连续请求两批，各返回 6 首；第二批新增 6 首，两批共 12 首无重复，`has_more` 均为 `true`。成功响应包含 `items`、`status_info` 与 `has_more`，可能不带顶层 `status_code`。

首批请求体：

```js
const firstUseTime = Math.floor(Date.now() / 1000);
const body = {
  played_media: [],
  is_first_request: true,
  is_did_first_request: true,
  did_first_use_time: firstUseTime,
  feed_counts: { mix_session_count: 1 },
};
```

同一设备后续批次使用同一个首次使用时间，将 `is_did_first_request` 设为 `false`；批次计数递增，`is_first_request` 仅用于第一批。`played_media` 携带已下发但仍未播放的待播曲目，例如：

```js
{
  type: "track",
  media_id: track.id,
  duration: Math.floor(track.duration / 1000),
  played_mills: -1,
}
```

这些条目属于待播队列，不能把它们当作实际听歌记录。接入播放器时应保留服务端顺序、按歌曲 ID 去重、提前补充下一批，并由播放器自己的队列处理返回上一首。本次两批没有重叠，不代表后续批次始终不重复。

## 听歌模式

`POST https://api.qishui.com/luna/pc/feed/mode`，请求体为 `{}`。

本次返回 `status_code=0`，从 `feed_mode_block[].feed_mode[]` 共解析出 45 个模式。推荐请求还可通过 `feed_preference` 选择熟悉、新鲜或场景模式；该参数来自下方协议参考，本次没有逐个调用场景推荐。

## 当前接入状态

汽水插件 1.4.0 已将 `POST /luna/pc/discover/mix` 的实时歌单加入“为你推荐”，封面、标题和歌单 ID 来自接口，支持分页去重。首页的“推荐歌曲”入口使用上述歌曲流，待播条目仍使用 `played_mills=-1`，没有虚报听歌记录。游客和已登录账号各实测取得 6 个歌单及封面、6 首推荐歌曲，且能打开推荐歌单。尚未实现上下划切歌手势。媒体播放仍使用现有公开音频流程，推荐元数据可用不代表会员完整播放已经接入。

探测入口为插件宿主的默认忽略测试 `qishui_continuous_recommendation_probe`，需显式设置 `MUSIC_QISHUI_PROBE_ROOT`。输出仅含字段名、模式及曲目数量、分页状态，不含 Cookie 或个人资料。

参数核对参考：[MyGo 汽水插件的接口测绘，附录 A5](https://github.com/qile222/mygo-music-qishui/blob/main/docs/API.md#附录-a5pc-听歌模式--发现2026-11-10-实测匿名或-cookie-均可)。本项目的可用性结论以本次真实接口结果为准。
