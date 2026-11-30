import {SITE, issuedCookies, request, rpc, session, hash33} from "./client.js";

export function account() {
  const saved = host.storage.get("session");
  if (saved?.expiresAt && saved.expiresAt <= Date.now()) {
    host.storage.remove("session");
    return null;
  }
  return session()?.user || null;
}

let attempt = 0;
export function signOut() {
  ++attempt;
  host.storage.remove("session");
}

function queryValue(url, name) {
  return new RegExp("[?&]" + name + "=([^&#]*)").exec(url)?.[1] || "";
}

async function authorize(callback, state) {
  if (!/^https:\/\/ssl\.ptlogin2\.graph\.qq\.com\/check_sig\?/.test(callback)) {
    throw new Error("QQ 未返回有效的授权回调");
  }
  const uin = queryValue(callback, "uin"), sig = queryValue(callback, "ptsigx");
  if (!/^\d+$/.test(uin) || !sig || /[\s'"<>]/.test(sig)) throw new Error("QQ 授权回调缺少签名");
  // Keep the escaped signature exactly as issued, including literal plus signs.
  const params = new URLSearchParams({uin, pttype:1, service:"ptqrlogin", nodirect:0,
    s_url:"https://graph.qq.com/oauth2.0/login_jump", ptlang:2052, ptredirect:100,
    aid:716027609, daid:383, j_later:0, low_login_hour:0, regmaster:0,
    pt_login_type:3, pt_aid:0, pt_aaid:16, pt_light:0, pt_3rd_aid:100497308});
  const checked = await request("https://ssl.ptlogin2.graph.qq.com/check_sig?" + params + "&ptsigx=" + sig,
    {redirect:"manual", headers:{Referer:"https://xui.ptlogin2.qq.com/"}});
  const cookies = issuedCookies(checked.headers);
  if (!cookies.p_skey) throw new Error("QQ 授权未下发登录凭据，请重新扫码");
  const form = new URLSearchParams({response_type:"code", client_id:100497308,
    redirect_uri:SITE + "portal/wx_redirect.html?login_type=1&surl=" + SITE,
    scope:"get_user_info,get_app_friends", state, switch:"", from_ptlogin:1,
    src:1, update_auth:1, openapi:"1010_1030", g_tk:hash33(cookies.p_skey, 5381),
    auth_time:Date.now(), ui:host.crypto.randomKey()});
  const authorized = await request("https://graph.qq.com/oauth2.0/authorize", {
    method:"POST", redirect:"manual", body:String(form),
    headers:{"Content-Type":"application/x-www-form-urlencoded"},
  }, cookies);
  const location = authorized.headers.get("location") || "";
  if (!/^https:\/\/y\.qq\.com\/portal\/wx_redirect\.html\?/.test(location) ||
      decodeURIComponent(queryValue(location, "state")) !== state) {
    throw new Error("QQ 音乐授权返回无效，请重新登录");
  }
  const code = decodeURIComponent(queryValue(location, "code"));
  if (!code) throw new Error("QQ 音乐未返回授权码");
  const data = await rpc("QQConnectLogin.LoginServer", "QQLogin", {code}, {saved:null, comm:{tmeLoginType:2}});
  return credential(data, 2);
}

function credential(data, loginType) {
  if (data.code) throw new Error("QQ 音乐拒绝本次授权，请在官方客户端完成验证后重试");
  const id = String(data.str_musicid || data.musicid || "");
  const key = data.musickey;
  if (!/^\d+$/.test(id) || id === "0" || typeof key !== "string" || !key || /[\s;\x00-\x1f\x7f]/.test(key)) {
    throw new Error("QQ 音乐未下发完整的账号凭据，请重新扫码");
  }
  const user = {id, name:data.nick || data.nickName || data.nickname || "QQ 音乐用户 " + id};
  const expires = Number(data.keyExpiresIn);
  return {user, loginType, cookies:{qqmusic_uin:id, qqmusic_key:key, uin:id, qm_keyst:key,
    ...(data.encryptUin ? {euin:String(data.encryptUin)} : {})},
    ...(Number.isFinite(expires) && expires > 0 ? {expiresAt:Date.now() + expires * 1000} : {})};
}

const WX_APP = "wx48db31d50e334801";

async function wechat(check) {
  while (true) {
    check();
    const state = host.crypto.randomKey();
    const page = await request("https://open.weixin.qq.com/connect/qrconnect?" + new URLSearchParams({
      appid:WX_APP, redirect_uri:SITE + "portal/wx_redirect.html?login_type=2&surl=" + SITE,
      response_type:"code", scope:"snsapi_login", state,
    }));
    const html = await page.text();
    const uuid = /\/connect\/qrcode\/([A-Za-z0-9_-]{8,128})/.exec(html)?.[1] ||
      /\buuid=([A-Za-z0-9_-]{8,128})/.exec(html)?.[1];
    if (!uuid) throw new Error("微信未返回有效的登录二维码，请稍后重试");
    const imageResponse = await request("https://open.weixin.qq.com/connect/qrcode/" + uuid,
      {responseType:"base64", headers:{Referer:"https://open.weixin.qq.com/"}});
    const image = await imageResponse.base64();
    const mime = image.startsWith("/9j/") ? "image/jpeg" : image.startsWith("iVBORw0KGgo") ? "image/png" : "";
    if (!mime || image.length > 256 * 1024) throw new Error("微信登录二维码无效");
    const qr = "data:" + mime + ";base64," + image;
    check();
    host.signInPrompt({qr, text:"请用微信扫码并确认登录；手机上可截屏后从扫一扫相册识别"});
    while (true) {
      await new Promise(resolve => setTimeout(resolve, 1500));
      check();
      let poll;
      try {
        poll = await request("https://lp.open.weixin.qq.com/connect/l/qrconnect?" +
          new URLSearchParams({uuid, _:Date.now()}), {signal:AbortSignal.timeout(10000), headers:{Referer:"https://open.weixin.qq.com/"}});
      } catch (error) {
        check();
        if (/timed out|超时|deadline has elapsed/i.test(String(error?.message))) continue;
        throw error;
      }
      check();
      const text = await poll.text();
      const status = /window\.wx_errcode\s*=\s*(\d+)/.exec(text)?.[1];
      if (status === "402") break;
      if (status === "408" || status === "404") {
        host.signInPrompt({qr, text:status === "404" ? "已扫码，请在微信中确认登录" : "请用微信扫码并确认登录"});
        continue;
      }
      if (status === "403") throw new Error("已取消微信授权，请重新扫码");
      const code = /window\.wx_code\s*=\s*['"]([A-Za-z0-9_-]+)['"]/.exec(text)?.[1];
      if (status !== "405" || !code) throw new Error("微信未确认本次登录，请重新扫码");
      const data = await rpc("music.login.LoginServer", "Login", {code, strAppid:WX_APP}, {saved:null, comm:{tmeLoginType:1}});
      check();
      return credential(data, 1);
    }
  }
}

export async function signIn({method = "qq"} = {}) {
  if (!["qq", "wechat"].includes(method)) throw new Error("不支持的 QQ 音乐登录方式");
  const current = ++attempt;
  const deadline = Date.now() + 8 * 60 * 1000;
  const check = () => {
    if (current !== attempt) throw new Error("QQ 音乐登录已取消");
    if (Date.now() >= deadline) throw new Error("QQ 音乐登录已超时，请重新扫码");
  };
  try {
    if (method === "wechat") {
      const candidate = await wechat(check);
      check();
      host.storage.set("session", candidate);
      return candidate.user;
    }
    while (true) {
      check();
      const response = await request("https://ssl.ptlogin2.qq.com/ptqrshow?" + new URLSearchParams({
        appid:716027609, e:2, l:"M", s:3, d:72, v:4, daid:383, pt_3rd_aid:100497308, t:Date.now(),
      }), {responseType:"base64", headers:{Referer:"https://xui.ptlogin2.qq.com/"}});
      const qrsig = issuedCookies(response.headers).qrsig;
      const image = await response.base64();
      if (!qrsig || !image.startsWith("iVBORw0KGgo") || image.length > 256 * 1024) {
        throw new Error("QQ 未返回有效的登录二维码");
      }
      const qr = "data:image/png;base64," + image;
      host.signInPrompt({qr, text:"请用手机 QQ 扫码并确认登录；手机上可截屏后从扫一扫相册识别"});
      while (true) {
        await new Promise(resolve => setTimeout(resolve, 2000));
        check();
        const poll = await request("https://ssl.ptlogin2.qq.com/ptqrlogin?" + new URLSearchParams({
          u1:"https://graph.qq.com/oauth2.0/login_jump", ptqrtoken:hash33(qrsig), ptredirect:0,
          h:1, t:1, g:1, from_ui:1, ptlang:2052, action:"0-0-" + Date.now(),
          js_ver:20102616, js_type:1, pt_uistyle:40, aid:716027609, daid:383,
          pt_3rd_aid:100497308, has_onekey:1,
        }), {headers:{Referer:"https://xui.ptlogin2.qq.com/"}}, {qrsig});
        const text = await poll.text();
        const callback = /^\s*ptuiCB\(([^]*?)\)\s*;?\s*$/.exec(text);
        const args = callback ? [...callback[1].matchAll(/'((?:\\.|[^'])*)'/g)].map(m => m[1]) : [];
        const status = args[0];
        if (status === "65") break;
        if (status === "66" || status === "67") {
          host.signInPrompt({qr, text:status === "67" ? "已扫码，请在手机 QQ 中确认登录" : "请用手机 QQ 扫码并确认登录"});
          continue;
        }
        if (status !== "0") throw new Error("QQ 未确认本次登录，请重新扫码");
        const candidate = await authorize(args[2], host.crypto.randomKey());
        check();
        host.storage.set("session", candidate);
        return candidate.user;
      }
    }
  } finally {
    if (current === attempt) host.signInPrompt();
  }
}
