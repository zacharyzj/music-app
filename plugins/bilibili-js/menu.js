import { API, EPISODE, SITE, VIDEO, jsonRequest, session, validId } from "./client.js";
import { account } from "./account.js";
import { statuses } from "./browse.js";

const SEASON = /^(bangumi|drama)(?::s([123]))?:([1-9]\d{0,17})$/;

// Only submit a choice offered for this track and login. Never send a cookie or
// a write URL to the UI, or accept an arbitrary folder/season from it.
let openMenu;

export async function trackMenu({track}) {
  openMenu = null;
  const user = await account();
  if (!user || !validId(user.id)) throw new Error("请先扫码登录哔哩哔哩");
  const cookies = session();
  if (!cookies.bili_jct) throw new Error("请重新扫码登录哔哩哔哩");
  const video = VIDEO.exec(track.id);
  const episode = EPISODE.exec(track.id);
  const season = SEASON.exec(track.id);
  const choices = [];
  let referrer;
  if (video) {
    referrer = SITE + "video/" + video[1] + "/";
    const {data} = await jsonRequest(API + "/x/web-interface/view?bvid=" + video[1], {cookies, referrer});
    const rid = data?.aid;
    if (!validId(rid)) throw new Error("未找到可收藏的视频");
    const params = new URLSearchParams({up_mid:user.id, type:2, rid});
    const folders = await jsonRequest(API + "/x/v3/fav/folder/created/list-all?" + params, {cookies, referrer});
    for (const f of folders.data?.list || []) {
      if (!validId(f?.id) || !f.title) continue;
      choices.push({id:"folder:" + f.id, title:f.title, selected:!!Number(f.fav_state),
        path:"/x/v3/fav/resource/deal", form:{rid, type:2, add_media_ids:f.id},
        message:"已收藏至「" + f.title + "」"});
    }
    if (!choices.length) throw new Error("没有可用的收藏夹");
  } else if (episode || season) {
    referrer = SITE + "bangumi/play/" + (season ? "ss" + season[3] : track.id);
    const query = season ? "season_id=" + season[3] : "ep_id=" + episode[1];
    const {data} = await jsonRequest(API + "/pgc/view/web/season?" + query, {cookies, referrer});
    const season_id = data?.season_id;
    const current = data?.user_status;
    if (!validId(season_id) || (season && String(season_id) !== season[3]) || !current) {
      throw new Error("未获取到剧集追看状态");
    }
    const anime = season ? season[1] === "bangumi" : [1, 4].includes(Number(data.type));
    const label = anime ? "追番" : "追剧";
    const followed = Number(current.follow ?? current.follow_status) > 0;
    if (followed) {
      const filter = Number(season?.[2] || 0);
      for (let status = 1; status <= 3; ++status) {
        const selected = Number(current.follow_status ?? filter) === status;
        if (season && selected) continue;
        choices.push({id:"status:" + status, title:"标记为" + statuses[status],
          selected, removeFromPage:filter > 0 && filter !== status, path:"/pgc/web/follow/status/update",
          form:{season_id, status}, message:"已标记为" + statuses[status]});
      }
      choices.push({id:"unfollow", title:"取消" + label, path:"/pgc/web/follow/del",
        form:{season_id}, message:"已取消" + label, removeFromPage:!!season});
    } else {
      choices.push({id:"follow", title:label, path:"/pgc/web/follow/add",
        form:{season_id}, message:"已" + label + "，可再次打开标记状态"});
    }
  } else {
    throw new Error("无效的视频编号");
  }
  openMenu = {track:track.id, login:cookies.SESSDATA, referrer, choices};
  return choices.map(({id, title, selected}) => ({id, title, selected:!!selected}));
}

export async function menuAction({id, track}) {
  const menu = openMenu;
  openMenu = null;
  const cookies = session();
  const choice = menu?.choices.find(c => c.id === id && !c.selected);
  if (!choice || menu.track !== track.id || menu.login !== cookies.SESSDATA) {
    throw new Error("操作已失效，请重新打开菜单");
  }
  await jsonRequest(API + choice.path, {cookies, referrer:menu.referrer, form:choice.form});
  return {message:choice.message, ...(choice.removeFromPage && {removeFromPage:true})};
}
