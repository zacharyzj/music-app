// Persist protocol metadata only. Never store response values, URLs or credentials.
let previous = "";
export function recordLogin(phase, data = {}, response, cookies = {}) {
  let extra = data.extra;
  if (typeof extra === "string") { try { extra = JSON.parse(extra); } catch { extra = null; } }
  const safe = {
    phase,
    httpStatus:response?.status || 0,
    status:String(data.status ?? "").slice(0, 32),
    errorCode:Number(data.error_code || 0),
    description:typeof data.description === "string" ? data.description
      .replace(/https?:\/\/[^\s]+/gi, "[URL]")
      .replace(/[A-Za-z0-9_+\/=.-]{16,}/g, "[redacted]").slice(0, 160) : "",
    frontier:data.is_frontier === true || data.is_frontier === "true" ? true : data.is_frontier === false || data.is_frontier === "false" ? false : null,
    accountFlow:typeof data.account_flow === "string" && /^[a-z_]{1,32}$/i.test(data.account_flow) ? data.account_flow : "",
    fields:Object.keys(data).filter(name => /^[a-zA-Z_]{1,64}$/.test(name)).sort(),
    extraFields:extra && typeof extra === "object" ? Object.keys(extra).filter(name => /^[a-zA-Z_]{1,64}$/.test(name)).sort() : [],
    cookieNames:Object.keys(cookies).filter(name => /^[a-zA-Z_.-]{1,64}$/.test(name)).sort(),
    hasSession:Boolean(cookies.sessionid || cookies.sessionid_ss),
    hasRedirect:Boolean(data.redirect_url || response?.headers.get("location")),
  };
  const identity = JSON.stringify(safe);
  if (identity === previous) return;
  previous = identity;
  try {
    const history = host.storage.get("loginDiagnostics") || [];
    host.storage.set("loginDiagnostics", [...history.slice(-11), {at:Date.now(), ...safe}]);
  } catch {
    // Diagnostic writes must not interrupt the authentication exchange.
  }
}

export function resetLoginDiagnostics() {
  previous = "";
  try { host.storage.remove("loginDiagnostics"); } catch {}
}
