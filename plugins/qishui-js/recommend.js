import {api, savedSession} from "./client.js";
import {imageUrl} from "./images.js";

const ID = /^\d{10,22}$/;
let scope = "", playlistIds = new Set(), songIds = new Set(), pending = [], batch = 0, firstUse = 0;
let feed = "", cursor, modes = [], radios = [], catalogUntil = 0;

function currentScope() {
  const saved = savedSession();
  const next = saved ? JSON.stringify(saved.cookies) : "guest";
  if (scope !== next) {
    scope = next;
    playlistIds.clear(); songIds.clear(); pending = []; batch = 0;
    feed = ""; cursor = undefined; modes = []; radios = []; catalogUntil = 0;
  }
}

function cover(...values) {
  return values.flat().map(v => imageUrl(v)).find(Boolean) || "";
}

function resources(block, depth = 0) {
  if (!block || depth > 5) return [];
  return [...(block.resources || []), ...(block.inner_block || []).flatMap(b => resources(b, depth + 1)),
    ...(block.blocks || []).flatMap(b => resources(b, depth + 1))];
}

export async function recommendedPlaylists(offset = 0) {
  currentScope();
  if (!offset) playlistIds.clear();
  const data = await api("/luna/pc/discover/mix", {}, {}, {allowGuest:true});
  const playlists = [];
  for (const resource of resources(data)) {
    const p = resource.entity?.playlist;
    const id = String(p?.id || "");
    if (!ID.test(id) || !p.title || playlistIds.has(id)) continue;
    playlistIds.add(id);
    playlists.push({id, name:p.title, owner:p.owner?.nickname || "汽水音乐推荐",
      imageUrl:cover(p.url_cover, p.cover_url, resource.style?.cover_url, resource.style?.cover_url_list)});
  }
  return {title:"为你推荐", playlists, more:data.has_more === true && playlists.length > 0 && playlistIds.size < 200,
    links:[{title:"推荐歌曲", page:"recommended-songs"}]};
}

async function loadModes() {
  currentScope();
  if (Date.now() < catalogUntil) return;
  const data = await api("/luna/pc/feed/mode", {}, {}, {allowGuest:true});
  const seen = new Set();
  modes = (data.feed_mode_block || []).flatMap(b => b.feed_mode || []).flatMap(m => {
    const id = m.entity?.feed_scene_mode?.scene_mode_id;
    if (!Number.isSafeInteger(id) || id <= 0 || !m.text || seen.has(id)) return [];
    seen.add(id);
    return [{page:"mode:scene:" + id, name:m.text, imageUrl:imageUrl(m.url_info)}];
  });
  catalogUntil = Date.now() + 5 * 60 * 1000;
}

export async function listeningModes(all = false) {
  await loadModes();
  const preferences = [{page:"mode:familiar", name:"熟悉模式"}, {page:"mode:fresh", name:"新鲜模式"}];
  if (all) return {title:"全部听歌模式", sections:[{title:"场景音乐", compact:true, pages:[...preferences, ...modes]}]};
  const data = await api("/luna/pc/discover", {}, {first_request:true, pc_new_discover_request:true}, {allowGuest:true});
  const seen = new Set();
  radios = resources(data).flatMap(r => {
    const id = String(r.resource_id || "");
    if (r.type !== "radio" || !ID.test(id) || !r.style?.title || seen.has(id)) return [];
    seen.add(id);
    const flow = /(?:[?&])flow_type=2(?:&|$)/.test(r.style.link || "") ? 2 : 1;
    return [{page:"radio:" + flow + ":" + id, name:r.style.title, owner:r.style.desc || "",
      imageUrl:cover(r.style.cover_url_list, r.style.cover_url)}];
  });
  return {title:"听歌模式", sections:[
    {title:"常用模式", compact:true, pages:[...preferences, ...modes.slice(0, 6)],
      links:[{title:"全部听歌模式", page:"listening-scenes"}]},
    {title:"探索更多新模式", pages:radios},
  ]};
}

export async function recommendedSongs(offset = 0, page = "recommended-songs") {
  currentScope();
  if (!offset || feed !== page) { songIds.clear(); pending = []; batch = 0; cursor = undefined; }
  feed = page;
  let title = "为你推荐 · 推荐歌曲", preference, radio;
  if (page.startsWith("mode:")) {
    if (page === "mode:familiar" || page === "mode:fresh") {
      preference = {preference_mode:page.slice(5)};
      title = page === "mode:familiar" ? "熟悉模式" : "新鲜模式";
    } else {
      await loadModes();
      const mode = modes.find(m => m.page === page);
      if (!mode) throw new Error("这个听歌模式已不可用，请返回听歌模式重新选择");
      preference = {scene_mode_id:Number(page.slice(11))};
      title = mode.name;
    }
  } else if (page.startsWith("radio:")) {
    radio = /^radio:([12]):(\d{10,22})$/.exec(page);
    if (!radio) throw new Error("汽水电台编号无效");
    title = radios.find(r => r.page === page)?.name || "探索电台";
  } else if (page !== "recommended-songs") throw new Error("不支持的汽水推荐页面");
  if (!firstUse) firstUse = Math.floor(Date.now() / 1000);
  const data = await api(radio ? "/luna/pc/feed/radio/tracks" : "/luna/pc/feed/song-tab", {}, radio ? {
    radio_id:radio[2], count:6, flow_type:Number(radio[1]), ...(cursor == null ? {} : {cursor}),
  } : {
    played_media:pending, is_first_request:batch === 0, is_did_first_request:!preference && batch === 0,
    ...(preference ? {feed_preference:preference} : {did_first_use_time:firstUse}),
    feed_counts:{mix_session_count:++batch},
  }, {allowGuest:true});
  cursor = data.next_cursor;
  const tracks = [];
  pending = [];
  for (const entry of data.items || []) {
    const track = entry.entity?.track_wrapper?.track || entry.entity?.track || entry.track;
    const id = String(track?.id || "");
    if (!ID.test(id)) continue;
    // These are pending tracks, never fabricated listening history.
    pending.push({type:"track", media_id:id, duration:Math.floor((track.duration || 0) / 1000), played_mills:-1});
    if (songIds.has(id)) continue;
    songIds.add(id);
    tracks.push({...track, id});
  }
  return {title, tracks, more:data.has_more === true && tracks.length > 0 && songIds.size < 200 && (!radio || cursor != null)};
}
