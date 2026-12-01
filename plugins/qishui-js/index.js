export {account, signIn, signOut} from "./account.js";
export {playlists, isLiked, like} from "./library.js";
import {detail, favoritePlaylist} from "./library.js";
import {savedSession} from "./client.js";
import {recommendedPlaylists, recommendedSongs, listeningModes} from "./recommend.js";

const BASE = "https://music.douyin.com/qishui/share/";
const FEATURED = [
  { id: "7203983736064622592", name: "抖音热歌推荐" },
  { id: "7458480994644787235", name: "看见音乐计划 · 周榜歌单" },
];
const ID = /^\d{10,22}$/;
const PAGE_SIZE = 50;
const playlistCache = new Map();
let lastSong;

function fromLink(link) {
  const path = /^https:\/\/(?:www|m)\.douyin\.com\/qishui\/(song|playlist)\/(\d{10,22})(?:[/?#]|$)/i.exec(link);
  if (path) return { kind: path[1] === "song" ? "track" : "playlist", id: path[2] };
  const share = /^https:\/\/(?:music|qishui)\.douyin\.com\/qishui\/share\/(track|playlist)\/?\?([^#]+)/i.exec(link);
  if (!share) return null;
  const id = new RegExp("(?:^|&)" + share[1] + "_id=(\\d{10,22})(?:&|$)").exec(share[2]);
  return id ? { kind: share[1], id: id[1] } : null;
}

async function reference(text, defaultKind) {
  if (ID.test(text)) return { kind: defaultKind, id: text };
  const link = text.match(/https?:\/\/[^\s，。！？、【】《》"'<>]+/i)?.[0];
  if (!link) return null;
  const short = /^https:\/\/qishui\.douyin\.com\/s\/([A-Za-z0-9_-]+)\/?(?:[?#].*)?$/i.exec(link);
  if (!short) return fromLink(link);
  const response = await fetch("https://qishui.douyin.com/s/" + short[1] + "/", { redirect: "manual" });
  const target = fromLink(response.headers.get("location") || "");
  if (!target) throw new Error("无法识别汽水短链，请粘贴展开后的歌曲或歌单链接");
  return target;
}

async function sharePage(kind, id) {
  if (!ID.test(id)) throw new Error("汽水歌曲或歌单编号无效");
  const response = await fetch(BASE + kind + "?" + kind + "_id=" + id);
  if (!response.ok) throw new Error("汽水分享页请求失败（HTTP " + response.status + "）");
  const html = await response.text();
  // The share page assigns JSON before its hydration script. Never execute page code.
  const data = /<script\b[^>]*>\s*(?:window\.)?_ROUTER_DATA\s*=\s*(\{[\s\S]*?\})\s*(?:;?\s*<\/script\s*>|;\s*function\s)/i.exec(html);
  const page = data && JSON.parse(data[1]).loaderData?.[kind + "_page"];
  if (!page) throw new Error("汽水分享页未提供可读取的公开数据");
  return page;
}

function media(value) {
  return typeof value === "string" && host.mediaAllowed(value) ? value : "";
}

function item(track) {
  if (!track || typeof track.id !== "string" || !ID.test(track.id) || !track.name) return null;
  return {
    id: track.id, name: track.name, artists: (track.artists || []).map(a => ({ name: a.name })),
    album: { name: track.album?.name || "" }, imageUrl: media(track.album?.url_cover?.urls?.[0]),
    duration: track.duration || 0, unavailable: Boolean(track.state?.blocked), downloadable: false,
  };
}

function publicAudio(option) {
  const track = option.trackInfo;
  if (!track || option.hasCopyright !== true || option.status_code !== 0 || option.encrypt !== false) return null;
  const url = media(option.url);
  if (!url) return null;
  const clip = Boolean(option.vid && option.vid !== track.vid &&
    (option.vid === track.preview?.vid || option.vid === track.audition_info?.vid));
  const length = Math.round(Number(option.offsetDuration) * 1000);
  const restricted = track.label_info?.only_vip_playable || option.group_playable_level === "pay" ||
    Number(option.offsetStart) > 0 || (length > 0 && length + 1000 < track.duration);
  // For an excerpt, use only the separately served preview recording.
  if (restricted && !clip) return null;
  const start = clip ? Math.round((option.offsetStart ?? option.previewStart ?? 0) * 1000) : 0;
  const duration = clip ? (length || track.audition_info?.duration_ms || track.preview?.duration) : track.duration;
  return duration > 0 ? { url, start, duration } : null;
}

async function song(id) {
  if (lastSong?.id === id && lastSong.until > Date.now()) return lastSong;
  const option = (await sharePage("track", id)).audioWithLyricsOption;
  const row = item(option?.trackInfo);
  if (!row || row.id !== id) throw new Error("汽水音乐找不到这首歌或歌曲已下架");
  const audio = publicAudio(option);
  row.unavailable ||= !audio;
  if (audio) row.duration = audio.duration;
  lastSong = { id, row, audio, lines: option.lyrics?.sentences || [], until: Date.now() + 30000 };
  return lastSong;
}

async function list(id) {
  const cached = playlistCache.get(id);
  if (cached && cached.until > Date.now()) return cached;
  const page = await sharePage("playlist", id);
  const info = page.playlistInfo;
  if (info?.id !== id || !Array.isArray(page.medias)) throw new Error("汽水音乐找不到这个公开歌单");
  const seen = new Set();
  const tracks = [];
  for (const entry of page.medias) {
    const row = item(entry.entity?.track);
    if (row && !seen.has(row.id)) { tracks.push(row); seen.add(row.id); }
  }
  const name = info.title;
  const title = info.count_tracks > tracks.length ? name + "（公开页 " + tracks.length + " 首）" : name;
  const result = { id, name, title, tracks, until: Date.now() + 600000 };
  // Keep only a few lists per session and never cache expiring media URLs in them.
  if (!playlistCache.has(id) && playlistCache.size >= 4) playlistCache.delete(playlistCache.keys().next().value);
  playlistCache.set(id, result);
  return result;
}

function slice(tracks, offset) {
  return { tracks: tracks.slice(offset, offset + PAGE_SIZE), more: offset + PAGE_SIZE < tracks.length };
}

export async function home({offset = 0} = {}) {
  return recommendedPlaylists(offset);
}

export async function browse({page, offset = 0} = {}) {
  if (page === "listening-modes" || page === "listening-scenes") return listeningModes(page === "listening-scenes");
  const data = await recommendedSongs(offset, page);
  return {...data, tracks:data.tracks.map(item).filter(Boolean)};
}

export async function liked({offset = 0} = {}) {
  const data = await detail(await favoritePlaylist(), offset);
  if (data.type !== 1) throw new Error("汽水音乐返回的喜欢歌单类型不一致");
  return {title:"喜欢的音乐", tracks:data.tracks.map(item).filter(Boolean), more:data.more};
}

export async function playlist({ id, offset = 0 }) {
  const ref = await reference(String(id).trim(), "playlist");
  if (ref?.kind !== "playlist") throw new Error("请输入汽水歌单编号或分享链接");
  if (savedSession()) {
    const data = await detail(ref.id, offset);
    return {name:data.name, tracks:data.tracks.map(item).filter(Boolean), more:data.more};
  }
  const data = await list(ref.id);
  return { name: data.title, ...slice(data.tracks, offset) };
}

export async function search({ query = "", kind = "tracks", offset = 0 }) {
  const text = query.trim();
  if (!text || !["tracks", "playlists"].includes(kind)) return {};
  const ref = await reference(text, kind === "playlists" ? "playlist" : "track");
  if (ref?.kind === "track") {
    return { tracks: kind === "tracks" && offset === 0 ? [(await song(ref.id)).row] : [] };
  }
  if (ref?.kind === "playlist") {
    const data = await list(ref.id);
    return kind === "playlists" ? { playlists: [{ id: data.id, name: data.title }] } : slice(data.tracks, offset);
  }
  if (/https?:\/\//i.test(text)) return {};
  const terms = text.toLowerCase().split(/\s+/);
  const matches = value => terms.every(term => value.toLowerCase().includes(term));
  if (kind === "playlists") return { playlists: FEATURED.filter(p => matches(p.name)) };
  const lists = await Promise.allSettled(FEATURED.map(p => list(p.id)));
  const found = new Map();
  for (const result of lists) {
    if (result.status !== "fulfilled") continue;
    for (const row of result.value.tracks) {
      if (matches([row.name, ...row.artists.map(a => a.name), row.album.name].join(" "))) found.set(row.id, row);
    }
  }
  const failed = lists.find(result => result.status === "rejected");
  if (failed && !found.size) throw failed.reason;
  return slice([...found.values()], offset);
}

export async function stream({ id }) {
  const { audio, row } = await song(id);
  if (row.unavailable || !audio) throw new Error("汽水音乐分享页未开放这首歌的试听");
  return { url: audio.url };
}

export async function lyrics({ id }) {
  const { audio, lines } = await song(id);
  if (!audio) return { lrc: "" };
  const lrc = [];
  for (const line of lines) {
    const start = Number(line.startMs);
    if (!line.text || !Number.isFinite(start) || start >= audio.start + audio.duration ||
        Number(line.endMs ?? start) < audio.start) continue;
    const ms = Math.max(0, start - audio.start);
    const pad = value => String(Math.floor(value)).padStart(2, "0");
    lrc.push("[" + pad(ms / 60000) + ":" + pad(ms / 1000 % 60) + "." + pad(ms % 1000 / 10) + "]" + line.text);
  }
  return { lrc: lrc.join("\n") };
}
