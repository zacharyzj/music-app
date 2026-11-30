import {recordLogin, resetLoginDiagnostics} from "./diagnostics.js";
import {profile, savedSession} from "./client.js";

const API = "https://api.qishui.com";
const SCAN = "https://bff-pc.qishui.com/light/invoke/scan_login";
const UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36";

function mergeCookies(headers, cookies) {
  for (const field of headers.getSetCookie()) {
    for (const part of field.split(/,(?=\s*[A-Za-z0-9_.-]+=)/)) {
      const pair = part.trim().split(";", 1)[0], index = pair.indexOf("=");
      const name = pair.slice(0, index), value = pair.slice(index + 1);
      if (index <= 0 || !/^[A-Za-z0-9_.-]+$/.test(name) ||
          ["__proto__", "constructor", "prototype"].includes(name) || /[\s;\x00-\x1f\x7f]/.test(value)) continue;
      if (value && !/;\s*max-age\s*=\s*0(?:\s*;|\s*$)/i.test(part)) cookies[name] = value;
      else delete cookies[name];
    }
  }
}

function hasSession(cookies) {
  return Boolean(cookies.sessionid || cookies.sessionid_ss);
}

function cookieHeader(cookies) {
  return Object.entries(cookies).map(([key, value]) => key + "=" + value).join("; ");
}

function redirect(response) {
  return response.status >= 300 && response.status < 400;
}

async function finishCallback(url, cookies) {
  for (let hop = 0; hop < 4; hop++) {
    if (!/^https:\/\/api\.qishui\.com(?:[/?][^#\s]*)?$/.test(url)) {
      throw new Error("汽水音乐返回了不受信任的登录回调");
    }
    const response = await fetch(url, {redirect:"manual", headers:{"User-Agent":UA, Cookie:cookieHeader(cookies)}});
    if (!response.ok && !redirect(response)) throw new Error("汽水登录回调失败（HTTP " + response.status + "）");
    mergeCookies(response.headers, cookies);
    recordLogin("callback", {}, response, cookies);
    if (hasSession(cookies) || !redirect(response)) return;
    url = response.headers.get("location") || "";
  }
  throw new Error("汽水登录回调次数过多，请重新扫码");
}

function common() {
  let device = host.storage.get("passportDevice");
  if (!/^\d+$/.test(device?.id || "") || !/^\d+$/.test(device?.install || "")) {
    const now = Date.now();
    device = {id:String(now), install:String(now + 1)};
    host.storage.set("passportDevice", device);
  }
  return {aid:386088, passport_jssdk_version:"2.4.13", passport_jssdk_type:"normal",
    is_from_ttaccountsdk:1, language:"zh", is_new_login:1, device_platform:"PC", version_code:30020100,
    device_id:device.id, install_id:device.install, did:device.id, iid:device.install};
}

async function request(path, cookies, form, query = {}) {
  const response = await fetch(API + path + "?" + new URLSearchParams({...common(), ...query}), {
    redirect:"manual",
    ...(form ? {method:"POST", body:String(new URLSearchParams(form))} : {}),
    headers:{"User-Agent":UA, "Content-Type":"application/x-www-form-urlencoded",
      Cookie:cookieHeader(cookies)},
  });
  if (!response.ok && !redirect(response)) throw new Error("汽水登录请求失败（HTTP " + response.status + "）");
  mergeCookies(response.headers, cookies);
  // Confirmation may arrive as a redirect carrying Set-Cookie, without a JSON body.
  if (redirect(response)) {
    const data = {redirect_url:response.headers.get("location"), status:hasSession(cookies) ? "confirmed" : "scanned"};
    recordLogin(path.includes("check_qrconnect") ? "poll" : "create", data, response, cookies);
    return data;
  }
  // Account IDs can exceed JavaScript's integer precision.
  const data = JSON.parse((await response.text()).replace(/("(?:user_id|uid|id)"\s*:\s*)(\d{16,})(?=\s*[,}])/g, '$1"$2"'));
  if (!data.data || typeof data.data !== "object") throw new Error("汽水音乐未返回有效的登录响应");
  recordLogin(path.includes("check_qrconnect") ? "poll" : "create", data.data, response, cookies);
  return data.data;
}

export async function account() {
  const saved = savedSession();
  if (!saved) return null;
  try { return await profile(); }
  catch (error) {
    if (error.code === "session-expired") return null;
    if (saved.user) return saved.user;
    throw error;
  }
}

let attempt = 0;
export function signOut() {
  ++attempt;
  host.storage.remove("session");
}

export async function signIn() {
  resetLoginDiagnostics();
  const current = ++attempt, deadline = Date.now() + 8 * 60 * 1000;
  const check = () => {
    if (attempt !== current) throw new Error("汽水音乐登录已取消");
    if (Date.now() >= deadline) throw new Error("汽水音乐登录已超时，请重新扫码");
  };
  try {
    while (true) {
      check();
      const cookies = {};
      const data = await request("/passport/web/get_qrcode/", cookies, null,
        {next:API, need_logo:"false", need_short_url:"false", is_frontier:"false"});
      const token = data.token;
      const scanToken = /[?&]token=([^&#]+)/.exec(data.qrcode_index_url || "")?.[1];
      if (typeof token !== "string" || !token || !scanToken) throw new Error("汽水音乐未返回有效的登录二维码");
      const qr = SCAN + "?" + String(new URLSearchParams({token:decodeURIComponent(scanToken), os:"Windows", computer_name:"Music Player"})).replace(/\+/g, "%20");
      host.signInPrompt({qr, text:"请用汽水音乐 App 搜索框右侧的扫一扫，扫码并确认登录"});
      let delay = 3000;
      let rejectedPolls = 0;
      while (true) {
        await new Promise(resolve => setTimeout(resolve, delay));
        check();
        const result = await request("/passport/web/check_qrconnect/", cookies, {
          token, next:API, need_logo:"false", need_short_url:"false", is_frontier:"false", is_new_login:1,
        });
        const status = String(result.status || "").toLowerCase();
        const error = Number(result.error_code || 0);
        if (error === 2046 || result.account_flow === "verify") {
          host.signInPrompt({qr, text:"需要二次验证，请在汽水音乐 App 中完成验证后返回"});
          delay = 5000;
          continue;
        }
        if (error === 7) {
          if (++rejectedPolls >= 3) throw new Error("汽水登录校验未通过（7），请取消后重新登录；如仍失败，请在官方客户端完成验证");
          host.signInPrompt({qr, text:"汽水登录校验暂未通过，正在重试…"});
          delay = 5000;
          continue;
        }
        rejectedPolls = 0;
        delay = 3000;
        if (status === "refused") throw new Error("已在手机端拒绝汽水音乐登录");
        if (["4", "5", "expired"].includes(status) || error === 4) break;
        if (error || ["failed", "error"].includes(status)) throw new Error("汽水音乐未确认本次登录，请重新扫码");
        if (!hasSession(cookies) && result.redirect_url) {
          await finishCallback(result.redirect_url, cookies);
        }
        // The passport's session cookie is the authentication grant. Its QR status
        // can remain "scanned" after the phone reports success; do not wait for 3.
        if (hasSession(cookies)) {
          const profile = result.user_info || {};
          const user = {id:String(profile.user_id || profile.uid || profile.id || "qishui"),
            name:profile.nickname || profile.name || "汽水音乐账号"};
          check();
          host.storage.set("session", {cookies, user});
          return user;
        }
        if (!["", "1", "new", "2", "scanned", "3", "confirmed"].includes(status)) {
          throw new Error("汽水音乐返回了未知登录状态，请重新扫码");
        }
        host.signInPrompt({qr, text:["2", "scanned"].includes(status) ? "已扫码，请在汽水音乐 App 中确认登录" :
          ["3", "confirmed"].includes(status) ? "已确认，正在等待汽水音乐下发登录凭据" : "请用汽水音乐 App 扫码并确认登录"});
      }
    }
  } finally {
    if (attempt === current) host.signInPrompt();
  }
}
