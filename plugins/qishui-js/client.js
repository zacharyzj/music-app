import {imageUrl} from "./images.js";

const API = "https://api.qishui.com";

export function savedSession() {
  const saved = host.storage.get("session");
  return saved?.cookies && (saved.cookies.sessionid || saved.cookies.sessionid_ss) ? saved : null;
}

function device() {
  let value = host.storage.get("passportDevice");
  if (!/^\d+$/.test(value?.id || "") || !/^\d+$/.test(value?.install || "")) {
    const now = Date.now();
    value = {id:String(now), install:String(now + 1)};
    host.storage.set("passportDevice", value);
  }
  return value;
}

export async function api(path, query = {}, body, {allowGuest = false} = {}) {
  const saved = savedSession();
  if (!saved && !allowGuest) throw new Error("请先登录汽水音乐");
  const identity = device();
  const params = {aid:386088, app_name:"luna_pc", region:"cn", geo_region:"cn", os_region:"cn",
    device_id:identity.id, iid:identity.install, version_name:"3.7.0", version_code:"30070000",
    channel:"official", build_mode:"master", ac:"wifi", tz_name:"Asia/Shanghai",
    device_platform:"windows", device_type:"Windows", os_version:"Windows 11", fp:identity.id, ...query};
  const headers = {
    "User-Agent":"LunaPC/3.7.0(452316191)", "x-luna-background-type":"foreground",
    "x-luna-is-background-req":"0", "x-luna-is-local-user":saved ? "1" : "0",
    ...(saved ? {Cookie:Object.entries(saved.cookies).map(([name,value])=>name + "=" + value).join("; ")} : {}),
  };
  const payload = body === undefined ? undefined : JSON.stringify(body);
  if (payload !== undefined) {
    headers["Content-Type"] = "application/json; charset=utf-8";
    headers["X-SS-STUB"] = host.crypto.md5(payload).toUpperCase();
  }
  const response = await fetch(API + path + "?" + new URLSearchParams(params), {
    headers, ...(payload === undefined ? {} : {method:"POST", body:payload}),
  });
  if (response.status === 401 || response.status === 403) {
    throw Object.assign(new Error("汽水音乐登录已失效，请重新登录"), {code:"session-expired"});
  }
  if (!response.ok) throw new Error("汽水音乐请求失败（HTTP " + response.status + "）");
  const text = await response.text();
  if (!text.trim()) throw new Error("汽水音乐未返回账号数据，请稍后重试");
  // Preserve numeric account and playlist IDs before JavaScript parses them.
  const data = JSON.parse(text.replace(/("(?:id|user_id|playlist_id|owner_id)"\s*:\s*)(\d{16,})(?=\s*[,}])/g, '$1"$2"'));
  const codes = [data.status_code, data.status_info?.status_code].filter(code=>code != null).map(Number);
  if (codes.includes(1000016)) {
    throw Object.assign(new Error("汽水音乐登录已失效，请重新登录"), {code:"session-expired"});
  }
  if (codes.some(code=>code !== 0)) throw new Error("汽水音乐请求失败（状态 " + codes.find(code=>code !== 0) + "）");
  return data;
}

export async function profile() {
  const saved = savedSession();
  if (!saved) throw new Error("请先登录汽水音乐");
  const cached = saved.user;
  if (/^\d+$/.test(cached?.id || "") && cached.name && cached.name !== "汽水音乐账号" &&
      typeof cached.imageUrl === "string" && saved.profileUpdatedAt &&
      Date.now() - saved.profileUpdatedAt < 10 * 60 * 1000) return cached;
  const info = (await api("/luna/pc/me")).my_info;
  if (!info || !/^\d+$/.test(String(info.id || "")) || !(info.nickname || info.public_name)) {
    throw new Error("汽水音乐未返回有效的账号资料");
  }
  const user = {id:String(info.id), name:info.nickname || info.public_name,
    imageUrl:imageUrl(info.artist_brief?.url_avatar || info.medium_avatar_url || info.thumb_avatar_url, 100)};
  const current = savedSession();
  if (!current || current.cookies.sessionid !== saved.cookies.sessionid ||
      current.cookies.sessionid_ss !== saved.cookies.sessionid_ss) throw new Error("汽水账号已更换，请重试");
  host.storage.set("session", {...current, user, profileUpdatedAt:Date.now()});
  return user;
}
