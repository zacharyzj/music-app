import {api, profile, savedSession} from "./client.js";

let directory, favorites;
let stateOwner = "";
const states = new Map();
const accountKey = () => {
  const saved = savedSession();
  return saved?.cookies.sessionid || saved?.cookies.sessionid_ss || "";
};
function ownerKey() {
  const owner = accountKey();
  if (owner !== stateOwner) {
    stateOwner = owner;
    states.clear();
    directory = favorites = undefined;
  }
  return owner;
}

function remember(tracks) {
  ownerKey();
  for (const track of tracks) {
    if (typeof track.state?.is_collected === "boolean") {
      states.set(String(track.id), {on:track.state.is_collected, at:Date.now()});
    }
  }
}

function playlistItem(row, owner) {
  if (!row || !/^\d{10,22}$/.test(String(row.id || ""))) return null;
  const image = row.url_cover;
  const cover = image?.urls?.[0];
  let imageUrl = typeof cover === "string" ? cover : "";
  if (imageUrl && image.uri && !imageUrl.includes(image.uri)) imageUrl += image.uri;
  return {id:String(row.id), name:row.title || row.public_title || "未命名歌单",
    owner:row.owner?.nickname || row.owner?.public_name || owner, imageUrl};
}

async function readDirectory() {
  const owner = ownerKey();
  if (!owner) throw new Error("请先登录汽水音乐");
  if (directory?.owner === owner && Date.now() - directory.at < 30000) return directory.rows;
  const user = await profile(), result = new Map(), cursors = new Set();
  let cursor = "0";
  for (let page = 0; page < 20; page++) {
    const data = await api("/luna/pc/user/playlist", {user_id:user.id, cursor, count:50});
    if (!Array.isArray(data.playlists)) throw new Error("汽水音乐未返回有效的个人歌单");
    for (const row of data.playlists) {
      const item = playlistItem(row, user.name);
      if (item && !result.has(item.id)) result.set(item.id, {...row, id:item.id});
    }
    const more = data.has_more === true || data.has_more === 1 ||
      (data.has_more == null && Number(data.total_num) > result.size);
    if (!more) {
      if (ownerKey() !== owner) throw new Error("汽水账号已更换，请重试");
      const rows = [...result.values()];
      directory = {owner, rows, at:Date.now()};
      return rows;
    }
    const next = String(data.next_cursor ?? data.cursor ?? (Number(cursor) + data.playlists.length));
    if (!next || next === cursor || cursors.has(next)) throw new Error("汽水歌单分页未前进，请重试");
    cursors.add(cursor);
    cursor = next;
  }
  throw new Error("汽水个人歌单分页过多，请稍后重试");
}

export async function playlists() {
  const user = await profile();
  return (await readDirectory()).filter(row=>Number(row.type) !== 1)
    .map(row=>playlistItem(row, user.name)).filter(Boolean);
}

export async function favoritePlaylist() {
  const rows = (await readDirectory()).filter(row=>Number(row.type) === 1);
  if (rows.length !== 1) throw new Error("汽水音乐未返回唯一的喜欢歌单，请刷新后重试");
  return rows[0].id;
}

async function detailPage(id, cursor, count) {
  const data = await api("/luna/pc/playlist/detail", {playlist_id:id, cursor:String(cursor), count});
  if (!data.playlist || String(data.playlist.id) !== id || !Array.isArray(data.media_resources)) {
    throw new Error("汽水音乐未返回有效的歌单详情");
  }
  const tracks = data.media_resources.map(row=>row.entity?.track_wrapper?.track).filter(Boolean);
  remember(tracks);
  return {name:data.playlist.title || data.playlist.public_title || "汽水歌单", tracks,
    type:Number(data.playlist.type), next:String(data.next_cursor ?? (Number(cursor) + data.media_resources.length)),
    more:data.has_more === true || data.has_more === 1};
}

export async function detail(id, offset) {
  return detailPage(id, offset, 50);
}

async function favoriteSnapshot(refresh = false) {
  const owner = ownerKey();
  if (!owner) throw new Error("请先登录汽水音乐");
  if (!refresh && favorites?.owner === owner && Date.now() - favorites.at < 30000) return favorites.ids;
  const id = await favoritePlaylist(), ids = new Set(), cursors = new Set();
  let cursor = "0";
  for (let page = 0; page < 128; page++) {
    const data = await detailPage(id, cursor, 100);
    if (data.type !== 1) throw new Error("汽水音乐返回的喜欢歌单类型不一致");
    for (const track of data.tracks) ids.add(String(track.id));
    if (!data.more) {
      if (ownerKey() !== owner) throw new Error("汽水账号已更换，请重试");
      favorites = {owner, ids, at:Date.now()};
      return ids;
    }
    if (!data.next || data.next === cursor || cursors.has(data.next)) throw new Error("汽水喜欢歌单分页未前进，请重试");
    cursors.add(cursor);
    cursor = data.next;
  }
  throw new Error("汽水喜欢歌单分页过多，请稍后重试");
}

const validTrack = id => /^[1-9]\d{9,21}$/.test(String(id));
export async function isLiked({ids = []} = {}) {
  if (!Array.isArray(ids) || ids.length > 200 || ids.some(id=>!validTrack(id))) throw new Error("汽水歌曲编号无效");
  if (!ownerKey()) return Object.fromEntries(ids.map(id=>[String(id), false]));
  const result = {}, unknown = [];
  for (const value of ids) {
    const id = String(value), state = states.get(id);
    if (state && Date.now() - state.at < 30000) result[id] = state.on;
    else unknown.push(id);
  }
  if (unknown.length) {
    const favoriteIds = await favoriteSnapshot();
    for (const id of unknown) result[id] = favoriteIds.has(id);
  }
  return result;
}

export async function like({id: value, on}) {
  const id = String(value);
  if (!validTrack(id) || typeof on !== "boolean") throw new Error("汽水喜欢操作参数无效");
  const owner = ownerKey();
  const before = await favoriteSnapshot();
  if (before.has(id) === on) return;
  try {
    await api(on ? "/luna/pc/me/collection/media" : "/luna/pc/me/collection/media/delete", {},
      {media:[{type:"track", id}], scene:""});
    for (let check = 0; check < 4; check++) {
      if (check) await new Promise(resolve=>setTimeout(resolve, 1000));
      if (ownerKey() !== owner) throw new Error("汽水账号已更换，请重新检查喜欢状态");
      favorites = undefined;
      if ((await favoriteSnapshot(true)).has(id) === on) {
        states.set(id, {on, at:Date.now()});
        return;
      }
    }
    throw new Error("汽水喜欢状态尚未确认，请重新打开歌单检查");
  } catch (error) {
    favorites = undefined;
    states.delete(id);
    throw error;
  }
}
