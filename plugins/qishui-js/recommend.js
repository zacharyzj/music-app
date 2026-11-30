import {api, savedSession} from "./client.js";

const ID = /^\d{10,22}$/;
let scope = "", playlistIds = new Set(), songIds = new Set(), pending = [], batch = 0, firstUse = 0;

function currentScope() {
  const saved = savedSession();
  const next = saved ? JSON.stringify(saved.cookies) : "guest";
  if (scope !== next) {
    scope = next;
    playlistIds.clear(); songIds.clear(); pending = []; batch = 0;
  }
}

function cover(...values) {
  return values.flatMap(v => typeof v === "string" ? [v] : Array.isArray(v) ? v : v?.urls || [])
    .find(v => typeof v === "string" && host.mediaAllowed(v)) || "";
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

export async function recommendedSongs(offset = 0) {
  currentScope();
  if (!offset) { songIds.clear(); pending = []; batch = 0; }
  if (!firstUse) firstUse = Math.floor(Date.now() / 1000);
  const data = await api("/luna/pc/feed/song-tab", {}, {
    played_media:pending, is_first_request:batch === 0, is_did_first_request:batch === 0,
    did_first_use_time:firstUse, feed_counts:{mix_session_count:++batch},
  }, {allowGuest:true});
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
  return {title:"为你推荐 · 推荐歌曲", tracks, more:data.has_more === true && tracks.length > 0 && songIds.size < 200};
}
