import { API, EPISODE, VIDEO, SITE, jsonRequest, mediaUrl, session } from "./client.js";
export {trackMenu, menuAction} from "./menu.js";
export {account, signIn, signOut} from "./account.js";
export {home, browse, search} from "./browse.js";

function firstMedia(representations) {
  for (const rep of representations) {
    for (const raw of [rep.baseUrl || rep.base_url || rep.url, ...(rep.backupUrl || rep.backup_url || [])]) {
      const url = mediaUrl(raw);
      if (url) return url;
    }
  }
  return "";
}

// Bilibili's quality IDs describe nominal resolution, including for portrait videos.
const qualityHeight = {6:240, 16:360, 32:480, 64:720, 74:720, 80:1080, 112:1080,
  116:1080, 120:2160, 125:2160, 126:2160, 127:4320};

function videoQualities(tracks) {
  const byHeight = new Map();
  tracks.sort((a, b) => Number(b.codecid === 7) - Number(a.codecid === 7) || b.bandwidth - a.bandwidth);
  for (const rep of tracks) {
    const height = qualityHeight[rep.id] || Math.min(rep.width || rep.height, rep.height);
    if (!Number.isInteger(height) || height <= 0 || byHeight.has(height)) continue;
    const url = firstMedia([rep]);
    if (url) byHeight.set(height, {height, url});
  }
  return [...byHeight.values()].sort((a, b) => b.height - a.height);
}

async function playback(id, video) {
  if (typeof id !== "string") throw new Error("无效的视频编号");
  const cookies = session();
  let referrer, path, params;
  if (EPISODE.test(id)) {
    referrer = SITE + "bangumi/play/" + id;
    path = "/pgc/player/web/playurl";
    params = new URLSearchParams({ep_id:id.slice(2), fnval:16});
  } else {
    const match = VIDEO.exec(id);
    if (!match) throw new Error("无效的哔哩哔哩 BV 号");
    const [, bvid, part] = match;
    referrer = SITE + "video/" + bvid + "/";
    const view = await jsonRequest(API + "/x/web-interface/view?bvid=" + bvid, {cookies, referrer});
    const cid = part ? view.data?.pages?.find(p => String(p.cid) === part)?.cid
      : view.data?.pages?.[0]?.cid || view.data?.cid;
    if (!cid) throw new Error("这个视频没有可播放的分 P");
    path = "/x/player/playurl";
    params = new URLSearchParams({bvid, cid, fnval:16});
  }
  if (video) {
    params.set("qn", "127");
    params.set("fourk", "1");
  }
  const {data} = await jsonRequest(API + path + "?" + params, {cookies, referrer});
  if (data?.is_preview) throw new Error("当前账号只获准试看这个视频");
  if (data?.is_drm) throw new Error("受保护的剧集请在哔哩哔哩官方客户端观看");
  if (data?.error_code) throw new Error("当前账号无法播放此视频，请检查观看权限");
  return {data, referrer};
}

export async function stream({id, video = false}) {
  const {data, referrer} = await playback(id, video);
  const audio = [...(data?.dash?.audio || [])].sort((a, b) => b.bandwidth - a.bandwidth);
  const audioUrl = firstMedia(audio);
  const combined = data?.durl?.length === 1 ? firstMedia(data.durl) : "";
  const loudness = {};
  const volume = data?.volume;
  if (Number.isFinite(volume?.measured_i) && volume.measured_i < 0 && volume.measured_i > -70) {
    loudness.gain = -18 - volume.measured_i;
    if (Number.isFinite(volume.measured_tp)) loudness.peak = 10 ** (volume.measured_tp / 20);
  }
  if (video) {
    const quality = Number(data?.quality) || 80;
    const tracks = (data?.dash?.video || []).filter(rep => !rep.id || rep.id <= quality);
    const qualities = videoQualities(tracks);
    const initial = qualities.find(q => q.height <= 1080) || qualities[0];
    // Legacy DASH responses may omit dimensions for the single picture stream.
    const url = initial?.url || firstMedia(tracks);
    if (url && audioUrl) return {...loudness, url, audioUrl, referrer, qualities};
    if (combined) {
      const height = qualityHeight[data?.quality];
      return {...loudness, url:combined, referrer, qualities:height ? [{height, url:combined}] : []};
    }
    if (url && !audio.length) return {...loudness, url, referrer, qualities};
    throw new Error("哔哩哔哩未向当前账号或游客提供可播放的视频");
  }
  if (audioUrl || combined) return {...loudness, url:audioUrl || combined, referrer};
  throw new Error("哔哩哔哩未向当前账号或游客提供可播放的音轨");
}

export function suggest() { return []; }
export function lyrics() { return {lrc:""}; }
