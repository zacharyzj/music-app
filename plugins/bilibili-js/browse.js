import { API, BV, jsonRequest, mediaUrl, searchPage, session, validId } from "./client.js";
import { account } from "./account.js";

const PAGE = 20;
const entities = {amp:"&", lt:"<", gt:">", quot:'"', apos:"'", nbsp:" "};

function plain(text) {
  return String(text || "").replace(/<\/?em(?:\s+[^>]*)?>/gi, "")
    .replace(/&(amp|lt|gt|quot|apos|nbsp|#\d+|#x[\da-f]+);/gi, (original, code) => {
      if (code[0] !== "#") return entities[code.toLowerCase()] ?? original;
      const n = code[1].toLowerCase() === "x" ? parseInt(code.slice(2), 16) : Number(code.slice(1));
      return n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : original;
    }).trim();
}

function track(video) {
  const seconds = typeof video.duration === "number" ? video.duration :
    String(video.duration || "0").split(":").reduce((total, part) => total * 60 + Number(part), 0);
  return {
    id:video.bvid, name:plain(video.title), artists:[{name:plain(video.author || video.owner?.name || video.upper?.name)}],
    duration:Number.isFinite(seconds) && seconds > 0 ? Math.round(seconds * 1000) : 0,
    imageUrl:mediaUrl(video.pic || video.cover), downloadable:false, videoMenu:"收藏",
  };
}

function tracks(videos) {
  return videos.filter(v => v && BV.test(v.bvid) && v.title).map(track);
}

export async function search({query = "", kind = "tracks", offset = 0}) {
  query = query.trim();
  if (!query || kind !== "tracks") return {tracks:[], more:false};
  const page = 1 + Math.floor(offset / PAGE);
  const data = await searchPage(query, page);
  if (!data || (!Array.isArray(data.result) && data.numResults !== 0)) {
    throw new Error("哔哩哔哩返回了无效的搜索结果");
  }
  return {tracks:tracks(data.result || []), more:page < Number(data.numPages)};
}

// Browse offsets advance by 50 in the host, independently of searchPageSize.
const BROWSE_STEP = 50;
const topics = ["音乐现场", "翻唱", "游戏原声"];
const library = {bangumi:"我的追番", drama:"我的追剧", favorites:"我的收藏", history:"播放历史"};
export const statuses = ["全部", "想看", "在看", "看过"];

async function read(path, params) {
  const {data} = await jsonRequest(API + path + "?" + new URLSearchParams(params), {cookies:session()});
  if (!data) throw new Error("哔哩哔哩没有返回内容，请稍后重试");
  return data;
}

let fresh = 0;
const seen = new Set();

export async function home({offset = 0} = {}) {
  const index = ++fresh;
  const data = await read("/x/web-interface/index/top/feed/rcmd", {
    fresh_type:3, fresh_idx:index, fresh_idx_1h:index, ps:PAGE,
  });
  if (!Array.isArray(data.item)) throw new Error("哔哩哔哩未返回推荐列表");
  if (!offset) seen.clear();
  const videos = tracks(data.item.filter(v => v?.goto === "av" && !v.business_info));
  const unique = videos.filter(video => {
    if (seen.has(video.id)) return false;
    seen.add(video.id);
    return true;
  });
  return {title:"为你推荐", tracks:unique, more:data.item.length > 0};
}

function list(items, count) {
  if (Array.isArray(items)) return items;
  if (count === 0) return [];
  throw new Error("哔哩哔哩返回了无效的列表");
}

async function following(page, mid, pn, status) {
  const tabs = statuses.map((title, i) => ({title, page:i ? page + ":s" + i : page}));
  const data = await read("/x/space/bangumi/follow/list", {
    type:page === "bangumi" ? 1 : 2, vmid:mid, pn, ps:PAGE,
    ...(status && {follow_status:status}),
  });
  const rows = list(data.list, data.total);
  const pages = rows.filter(s => validId(s?.season_id) && s.title).map(s => ({
    page:tabs[status].page + ":" + s.season_id,
    name:plain(s.title), videoMenu:"标记状态",
    imageUrl:mediaUrl(s.horizontal_cover_16_9) || mediaUrl(s.cover),
    owner:[s.is_new ? "有更新" : "", s.new_ep?.index_show, typeof s.progress === "string" && s.progress, s.badge]
      .filter(Boolean).join(" · "),
  }));
  return {title:library[page], tabs, pages, more:pn * PAGE < data.total};
}

function back(page) {
  return [{title:"返回" + library[page.split(":")[0]], page}];
}

// A single season response can contain over a thousand episodes. Keep just
// the current account's open season in memory while scrolling through it.
let currentSeason;

async function episodes(page, season, order, offset, mid) {
  const key = mid + ":" + season;
  const data = offset && currentSeason?.key === key
    ? currentSeason.data : await read("/pgc/view/web/season", {season_id:season});
  // Season rights.area_limit is a policy ID. Only user_status tells us whether it applies.
  if (data.user_status?.area_limit) throw new Error("当前地区无法观看这部作品");
  const title = plain(data.title || data.season_title);
  const last = data.user_status?.progress?.last_ep_id;
  const all = list(data.episodes, data.total).filter(ep => validId(ep?.id) && !ep.pv);
  currentSeason = {key, data};
  const base = page + ":" + season;
  const links = back(page);
  const resume = all.findIndex(ep => String(ep.id) === String(last));
  if (order) links.push({title:"从头看", page:base});
  if (order !== "latest" && all.length > 1) links.push({title:"最新优先", page:base + ":latest"});
  if (order !== "resume" && resume >= 0) links.push({title:"上次看到", page:base + ":resume"});
  if (order === "latest") all.reverse();
  const start = offset + (order === "resume" ? Math.max(0, resume) : 0);
  const tracks = all.slice(start, start + BROWSE_STEP).map(ep => ({
    id:"ep" + ep.id,
    name:plain(ep.show_title || [ep.title, ep.long_title].filter(Boolean).join(" ") || title),
    artists:[{name:[last && String(ep.id) === String(last) && "上次看到", ep.badge, title].filter(Boolean).join(" · ")}],
    imageUrl:mediaUrl(ep.cover) || mediaUrl(data.cover),
    duration:Number.isSafeInteger(ep.duration) && ep.duration > 0 ? ep.duration : 0,
    downloadable:false, videoMenu:"标记状态",
  }));
  return {title, tracks, links, more:start + BROWSE_STEP < all.length};
}

async function folders(mid, pn) {
  const data = await read("/x/v3/fav/folder/created/list", {up_mid:mid, pn, ps:PAGE});
  const pages = list(data.list, data.count).filter(f => validId(f?.id) && f.title).map(f => ({
    page:"favorites:" + f.id, name:plain(f.title), owner:(f.media_count || 0) + " 个收藏",
    imageUrl:mediaUrl(f.cover),
  }));
  return {title:library.favorites, pages, more:data.has_more ?? pn * PAGE < data.count};
}

async function favorites(folder, pn) {
  const data = await read("/x/v3/fav/resource/list", {media_id:folder, pn, ps:PAGE, platform:"web"});
  const videos = list(data.medias, data.info?.media_count)
    .filter(v => v?.type === 2 && v.title !== "已失效视频")
    .map(v => ({...v, bvid:v.bvid || v.bv_id}));
  return {title:plain(data.info?.title) || library.favorites, tracks:tracks(videos),
    more:data.has_more ?? pn * PAGE < data.info?.media_count, links:back("favorites")};
}

function historyTrack(row) {
  const h = row?.history;
  if (!h || !row.title || row.title === "已失效视频") return [];
  const episode = h.business === "pgc" && validId(h.epid);
  if (!episode && !(h.business === "archive" && BV.test(h.bvid))) return [];
  const progress = row.progress === -1 ? "已看完" : row.progress > 0
    ? "看到 " + Math.floor(row.progress / 60) + ":" + String(row.progress % 60).padStart(2, "0") : "";
  const part = !episode && h.page > 1 && validId(h.cid);
  const detail = episode ? row.long_title || row.show_title : part ? "P" + h.page + " " + (h.part || "") : "";
  const video = track({...row, title:[row.title, detail].filter(Boolean).join(" · "),
    author:[progress, row.author_name || row.badge].filter(Boolean).join(" · ")});
  video.id = episode ? "ep" + h.epid : part ? h.bvid + ":" + h.cid : h.bvid;
  if (episode) video.videoMenu = "标记状态";
  return [video];
}

// The host pages by offset. Keep the server cursor for the next read and its retry.
let historyPage;
async function history(mid, offset) {
  if (!offset) historyPage = {mid, cursors:new Map([[0, {}]])};
  const cursor = historyPage?.mid === mid && historyPage.cursors.get(offset);
  if (!cursor) throw new Error("播放历史已更新，请重新打开播放历史");
  const data = await read("/x/web-interface/history/cursor", {ps:PAGE, ...cursor});
  const rows = list(data.list, data.count);
  const {max, business, view_at} = data.cursor || {};
  const more = rows.length > 0 && data.has_more !== false && validId(max) && validId(view_at)
    && !!business && (max !== cursor.max || business !== cursor.business || view_at !== cursor.view_at);
  if (more) historyPage.cursors.set(offset + BROWSE_STEP, {max, business, view_at});
  historyPage.cursors.delete(offset - BROWSE_STEP);
  return {title:library.history, tracks:rows.flatMap(historyTrack), more};
}

export async function browse({page, offset = 0}) {
  const pn = 1 + Math.floor(offset / BROWSE_STEP);
  if (topics.includes(page)) {
    const result = await search({query:page, offset:(pn - 1) * PAGE});
    return {title:page, ...result, links:topics.map(title => ({title, page:title}))};
  }
  const route = /^(bangumi|drama|favorites|history)(?::s([123]))?(?::([1-9]\d{0,17})(?::(latest|resume))?)?$/.exec(page);
  if (!route || (route[1] === "favorites" && (route[2] || route[4])) || (route[1] === "history" && page !== "history")) {
    throw new Error("没有这个哔哩哔哩分类");
  }
  const [, section, status, detail, order] = route;
  const user = await account();
  if (!user || !validId(user.id)) throw new Error("请先扫码登录哔哩哔哩，再查看" + library[section]);
  if (section === "favorites") return detail ? favorites(detail, pn) : folders(user.id, pn);
  if (section === "history") return history(user.id, offset);
  const parent = status ? section + ":s" + status : section;
  return detail ? episodes(parent, detail, order, offset, user.id) : following(section, user.id, pn, Number(status || 0));
}
