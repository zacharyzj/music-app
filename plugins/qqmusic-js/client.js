export const SITE = "https://y.qq.com/";
export const API = "https://u.y.qq.com/cgi-bin/musicu.fcg";
export const UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36";

export function session() {
  const saved = host.storage.get("session");
  if (!saved?.cookies?.qqmusic_key || !/^\d+$/.test(saved.user?.id || "") ||
      (saved.expiresAt && saved.expiresAt <= Date.now())) return null;
  return saved;
}

export function cookieHeader(cookies = {}) {
  return Object.entries(cookies).filter(([name, value]) =>
    /^[A-Za-z0-9_]+$/.test(name) && typeof value === "string" && value && !/[\s;\x00-\x1f\x7f]/.test(value)
  ).map(([name, value]) => name + "=" + value).join("; ");
}

export function issuedCookies(headers) {
  const cookies = {};
  for (const line of headers.getSetCookie()) {
    // Also accept proxies combining fields; Expires commas are not cookie boundaries.
    for (const entry of line.split(/,(?=\s*[A-Za-z0-9_]+=)/)) {
      const pair = entry.trim().split(";", 1)[0];
      const separator = pair.indexOf("=");
      const name = pair.slice(0, separator), value = pair.slice(separator + 1);
      if (separator > 0 && /^[A-Za-z0-9_]+$/.test(name) && value && !/[\s;\x00-\x1f\x7f]/.test(value)) cookies[name] = value;
    }
  }
  return cookies;
}

export function hash33(value, seed = 0) {
  let hash = seed;
  for (let i = 0; i < value.length; i++) hash = (hash * 33 + value.charCodeAt(i)) >>> 0;
  return hash & 0x7fffffff;
}

export async function request(url, options = {}, cookies = {}) {
  const response = await fetch(url, {...options, headers:{
    "User-Agent":UA, Referer:SITE, ...options.headers,
    ...(Object.keys(cookies).length ? {Cookie:cookieHeader(cookies)} : {}),
  }});
  if (!response.ok && !(options.redirect === "manual" && response.status >= 300 && response.status < 400)) {
    throw new Error("QQ 音乐请求失败（HTTP " + response.status + "）");
  }
  return response;
}

export async function rpc(module, method, param, {saved = session(), comm = {}, bare = false} = {}) {
  const cookies = saved?.cookies || {};
  const key = bare ? module : "req";
  const body = {
    ...(!bare ? {comm:{ct:24, cv:4747474, platform:"yqq.json", need_new_code:1, format:"json", inCharset:"utf-8", outCharset:"utf-8", notice:0,
      uin:saved?.user.id || "0", g_tk:hash33(cookies.qqmusic_key || "", 5381),
      g_tk_new_20200303:hash33(cookies.qqmusic_key || "", 5381),
      ...(saved ? {authst:cookies.qqmusic_key, tmeLoginType:saved.loginType === 1 ? 1 : 2} : {}), ...comm}} : {}),
    [key]:{module, method, param},
  };
  const response = await request(API, {method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(body)}, cookies);
  const result = await response.json();
  const part = result[key];
  const code = result.code || part?.code || 0;
  if (code !== 0 || !part || part.data == null) {
    const error = new Error([1000, 10000, 104400, 104401].includes(code) ?
      "QQ 音乐登录已失效，请重新扫码登录" : "QQ 音乐接口请求失败（" + code + "）");
    error.code = code;
    throw error;
  }
  return part.data;
}

export function requireSession() {
  const saved = session();
  if (!saved || (saved.expiresAt && saved.expiresAt <= Date.now())) throw new Error("请先扫码登录 QQ 音乐");
  return saved;
}
