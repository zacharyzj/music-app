// Official UrlInfo values may contain a CDN prefix and URI instead of a full URL.
export function imageUrl(value, size = 320) {
  if (typeof value === "string") return host.mediaAllowed(value) ? value : "";
  for (const base of value?.urls || []) {
    const url = value.uri ? base + value.uri + "~" + (value.template_prefix ?
      value.template_prefix + "-crop-center:" + size + ":" + size + ".png" : "c5_" + size + "x" + size + ".png") : base;
    if (host.mediaAllowed(url)) return url;
  }
  return "";
}
