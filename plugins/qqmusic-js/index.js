import {SITE, request, rpc, session, requireSession} from "./client.js";
export {account, signIn, signOut} from "./account.js";

const PAGE = 20;
const MID = /^[A-Za-z0-9]{1,64}$/;

function identifier(value) {
  const id = String(value ?? "");
  if (!MID.test(id)) throw new Error("QQ 音乐资源编号无效");
  return id;
}

function plain(value) {
  return String(value || "").replace(/<\/?(?:em|span)(?:\s[^>]*)?>/gi, "")
    .replace(/&amp;/g, "&").replace(/&quot;/g, '"').replace(/&#39;|&apos;/g, "'")
    .replace(/&lt;/g, "<").replace(/&gt;/g, ">");
}

function cover(mid, kind = "album") {
  return MID.test(String(mid || "")) ? "https://y.gtimg.cn/music/photo_new/T00" +
    (kind === "artist" ? "1R300x300M000" : "2R300x300M000") + mid + ".jpg" : "";
}

function track(raw) {
  const data = raw?.songInfo || raw?.songinfo || raw;
  const mid = String(data?.mid || data?.songmid || "");
  if (!MID.test(mid) || !(data.name || data.songname || data.title)) return null;
  return {id:mid, name:plain(data.title || data.name || data.songname),
    artists:(data.singer || []).map(a => ({id:String(a.mid || a.id || ""), name:plain(a.name)})),
    album:{id:String(data.album?.mid || data.albummid || ""), name:plain(data.album?.name || data.albumname)},
    imageUrl:cover(data.album?.mid || data.albummid), duration:Number(data.interval || 0) * 1000,
    unavailable:!session() && Boolean(data.pay?.pay_play || data.pay?.payplay), downloadable:false};
}

function rows(values) { return (values || []).map(track).filter(Boolean); }
function more(data, offset, count, total) {
  return {tracks:rows(data), more:Number.isFinite(Number(total)) ? offset + count < Number(total) : count === PAGE};
}

function playlistItem(raw) {
  const id = String(raw.tid || raw.dissid || raw.diss_id || raw.id || "");
  if (!/^\d+$/.test(id) || id === "0") return null;
  const image = String(raw.cover_url_big || raw.cover_url_medium || raw.diss_cover || raw.imgurl || raw.logo || "").replace(/^http:\/\//, "https://");
  return {id, name:plain(raw.title || raw.dissname || raw.diss_name || raw.name || "歌单"),
    imageUrl:host.mediaAllowed(image) ? image : "", owner:plain(raw.creator?.name || raw.nickname || "")};
}

export async function search({query = "", kind = "tracks", offset = 0}) {
  const types = {tracks:0, artists:1, albums:2, playlists:3};
  if (!query.trim() || !(kind in types)) return {};
  const result = await rpc("music.search.SearchCgiService", "DoSearchForQQMusicDesktop", {
    query:query.trim(), search_type:types[kind], num_per_page:PAGE, page_num:Math.floor(offset / PAGE) + 1,
  }, {bare:true, saved:null});
  const body = result.body || result;
  const group = body[{tracks:"song", artists:"singer", albums:"album", playlists:"songlist"}[kind]];
  if (!Array.isArray(group?.list)) throw new Error("QQ 音乐未返回有效的搜索结果");
  if (result.meta?.is_filter < 0) throw new Error("QQ 音乐暂时限制了搜索请求，请稍后重试");
  const list = group.list;
  const count = list.length;
  const hasMore = Number(group.sum ?? group.totalnum ?? result.meta?.sum ?? 0) > offset + count;
  if (kind === "tracks") return {...more(list, offset, count, group.sum ?? group.totalnum ?? result.meta?.sum), more:hasMore};
  if (kind === "playlists") return {playlists:list.map(playlistItem).filter(Boolean), more:hasMore};
  if (kind === "artists") return {artists:list.map(a => ({id:String(a.singerMID || a.singer_mid || a.mid || a.singerid),
    name:plain(a.singerName || a.singer_name || a.name), imageUrl:cover(a.singerMID || a.singer_mid || a.mid, "artist")})), more:hasMore};
  return {albums:list.map(a => ({id:String(a.albumMID || a.album_mid || a.mid || a.albumID),
    name:plain(a.albumName || a.album_name || a.name), imageUrl:cover(a.albumMID || a.album_mid || a.mid),
    artists:(a.singer || []).map(s => ({name:plain(s.name)}))})), more:hasMore};
}

export function home() {
  return {title:"QQ 音乐", links:[{title:"流行歌曲", page:"pop"}, {title:"华语新歌", page:"new"}]};
}

export async function browse({page}) {
  const query = {pop:"热门歌曲", new:"华语新歌"}[page];
  if (!query) throw new Error("没有这个 QQ 音乐分类");
  return {title:query, ...await search({query})};
}

function playlistId(value) {
  const text = String(value || "").trim();
  const id = /^\d{1,20}$/.test(text) ? text :
    /^https:\/\/(?:y|i)\.qq\.com\//i.test(text) ?
      /(?:[?&](?:id|disstid|dissid)=|\/playlist\/)(\d{1,20})(?:[&#/?]|$)/.exec(text)?.[1] : "";
  if (!id || !Number.isSafeInteger(Number(id))) throw new Error("请输入 QQ 音乐歌单编号或完整分享链接");
  return id;
}

export async function playlist({id, offset = 0}) {
  const data = await rpc("music.srfDissInfo.DissInfo", "CgiGetDiss", {
    disstid:Number(playlistId(id)), dirid:0, tag:true, song_begin:offset, song_num:PAGE,
    userinfo:true, orderlist:true, onlysonglist:false,
  });
  const list = data.songlist || data.songs || [];
  return {name:plain(data.dirinfo?.title || data.dissinfo?.dissname || data.dissname || "QQ 音乐歌单"),
    ...more(list, offset, list.length, data.total_song_num ?? data.total),
    ...(data.hasmore != null ? {more:Boolean(data.hasmore)} : {})};
}

export async function album({id, offset = 0}) {
  id = identifier(id);
  const data = await rpc("music.musichallAlbum.AlbumSongList", "GetAlbumSongList", {
    ...( /^\d+$/.test(id) ? {albumId:Number(id)} : {albumMid:id}), begin:offset, num:PAGE,
  });
  const list = data.songList || data.song_list || [];
  return {album:{id, name:plain(data.albumName || list[0]?.songInfo?.album?.name || "专辑")},
    ...more(list, offset, list.length, data.totalNum ?? data.total_num)};
}

export async function artist({id, offset = 0}) {
  id = identifier(id);
  const data = await rpc("musichall.song_list_server", "GetSingerSongList", {
    singerMid:id, begin:offset, num:PAGE, order:1,
  });
  const list = data.songList || data.songlist || [];
  return {artist:{id, name:plain(data.singerName || "歌手歌曲")},
    ...more(list, offset, list.length, data.totalNum ?? data.total)};
}

export async function playlists() {
  const saved = requireSession();
  const data = await rpc("music.musicasset.PlaylistBaseRead", "GetPlaylistByUin", {uin:saved.user.id});
  return (data.v_playlist || data.playlist || []).map(playlistItem).filter(Boolean);
}

export async function liked({offset = 0} = {}) {
  const saved = requireSession();
  const data = await rpc("music.musicasset.PlaylistBaseRead", "GetPlaylistByUin", {uin:saved.user.id});
  const favorite = (data.v_playlist || data.playlist || []).find(p => Number(p.dirid ?? p.dirId) === 201);
  const id = favorite && playlistItem(favorite)?.id;
  if (!id) throw new Error("QQ 音乐未返回喜欢的歌曲歌单");
  return {title:"喜欢的歌曲", ...await playlist({id, offset})};
}

export async function stream({id}) {
  id = identifier(id);
  const saved = session();
  const detail = await rpc("music.pf_song_detail_svr", "get_song_detail_yqq", {song_mid:id});
  const song = detail.track_info;
  if (!song || String(song.mid) !== id) throw new Error("QQ 音乐找不到这首歌");
  const media = identifier(song.file?.media_mid || song.mid);
  const guid = String(Date.now());
  const data = await rpc("vkey.GetVkeyServer", "CgiGetVkey", {
    guid, songmid:[id], songtype:[Number(song.type) || 0], uin:saved?.user.id || "0",
    loginflag:saved ? 1 : 0, platform:"20", filename:["M500" + media + ".mp3"],
  });
  const file = data.midurlinfo?.[0];
  if (!file?.purl) throw new Error(saved ? "QQ 音乐未向当前账号开放这首歌的播放权限" : "这首歌需要登录或会员权限，请先登录 QQ 音乐");
  const candidates = /^https?:\/\//.test(file.purl) ? [file.purl] :
    (data.sip || []).map(base => String(base).replace(/\/$/, "") + "/" + file.purl.replace(/^\//, ""));
  for (const url of candidates) {
    const secure = url.replace(/^http:\/\//, "https://");
    if (host.mediaAllowed(secure)) return {url:secure, referrer:SITE};
  }
  throw new Error("QQ 音乐未返回可用的安全播放地址");
}

export async function lyrics({id}) {
  id = identifier(id);
  const response = await request("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?" +
    new URLSearchParams({songmid:id, format:"json", nobase64:1, g_tk:5381}), {}, session()?.cookies);
  const data = await response.json();
  if (data.code !== 0) throw new Error("QQ 音乐歌词请求失败");
  return {lrc:plain(data.lyric), translatedLrc:plain(data.trans)};
}
