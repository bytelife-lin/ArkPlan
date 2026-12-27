const invoke = window.__TAURI__.core.invoke;

let appState = null;
let verifyTimer = null;
let loginTimer = null;
let autoLoadedKey = null;
let prevStatus = null;
let lastFailedMessage = null;
/* 「当前模型」大卡片是否展示：默认关闭，状态持久化在 settings.json */
let showCurrentModel = false;
let latestModels = [];

const $ = (id) => document.getElementById(id);

/* ---------- 通用 UI ---------- */

/* 只有失败才提示：以模态对话框明确告知原因；成功操作一律静默。 */
function showErrorDialog(message) {
  const el = $("errorText");
  if (!el) return;
  el.textContent = String(message || "操作失败");
  $("errorModal").classList.remove("hidden");
}

function fmt(value, digits = 3) {
  if (value === null || value === undefined || Number.isNaN(value)) return "-";
  const fixed = Number(value).toFixed(digits).replace(/\.?0+$/, "");
  const [int, dec] = fixed.split(".");
  const withSep = int.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  return dec ? `${withSep}.${dec}` : withSep;
}

function fmtPercent(ratio) {
  return (Math.max(0, ratio) * 100).toFixed(2) + "%";
}

function fmtTime(ms) {
  if (!ms || ms < 0) return "不重置";
  const d = new Date(ms);
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function relative(ms) {
  if (!ms || ms < 0) return "";
  const diff = ms - Date.now();
  if (diff <= 0) return "已到重置时间";
  const hours = Math.floor(diff / 3600000);
  const days = Math.floor(hours / 24);
  if (days > 0) return `约 ${days} 天 ${hours % 24} 小时后重置`;
  const mins = Math.floor((diff % 3600000) / 60000);
  return `约 ${hours} 小时 ${mins} 分钟后重置`;
}

/* ---------- 状态 ---------- */

function renderState() {
  const s = appState;
  if (!s) return;

  const dot = $("statusDot");
  dot.className = "dot";
  if (s.status === "ready") dot.classList.add("ready");
  else if (s.status === "waiting_login" || s.status === "launching" || s.status === "unverified") dot.classList.add("waiting");
  else if (s.status === "expired" || s.status === "failed") dot.classList.add("error");

  $("accountLabel").textContent = s.account && s.account !== "-" ? `账号 ${s.account}` : "未登录";
  const plan = $("planLabel");
  if (s.plan_type) {
    plan.textContent = `套餐 ${s.plan_type}`;
    plan.classList.remove("hidden");
  } else {
    plan.classList.add("hidden");
  }
  $("regionLabel").textContent = s.region;

  // 入口按钮：未登录 / 启动中 / 失败 / 过期 都要留一个可点的登录入口；
  // 等待登录（浏览器已连接）时主按钮是「检查登录状态」；就绪时都不显示。
  // 没有受控浏览器时（只用本地凭证启动、或浏览器已被关闭），waiting_login / unverified
  // 也必须露出「启动并登录」，否则「检查登录状态」只会反复提示却无处重新拉起浏览器。
  const hasBrowser = !!s.browser_port;
  const needCheck = s.status === "waiting_login" || s.status === "expired" || s.status === "unverified";
  const showLogin = s.status !== "ready" && !(hasBrowser && (s.status === "waiting_login" || s.status === "unverified"));
  $("btnLogin").classList.toggle("hidden", !showLogin);
  $("btnLogin").textContent = s.status === "expired" ? "重新登录" : "启动并登录";
  $("btnLogin").disabled = s.status === "launching";
  $("btnCheck").classList.toggle("hidden", !needCheck);
  $("btnCheck").disabled = !needCheck;
  $("btnRefreshAll").disabled = s.status !== "ready";

  const hintMap = {
    not_started: "尚未连接浏览器，点击「启动并登录」",
    launching: "正在启动浏览器…",
    waiting_login: "等待登录：已打开浏览器，请完成登录后点击「检查登录状态」",
    ready: "",
    unverified: "本地登录信息尚未校验：点击「检查登录状态」",
    expired: "登录已过期，请在浏览器中重新登录后点击「检查登录状态」",
    failed: s.message,
  };
  $("usageHint").textContent = s.status === "ready" ? "" : hintMap[s.status] || s.message;
  $("modelHint").textContent = s.status === "ready" ? "" : hintMap[s.status] || s.message;

  if (s.status === "ready") {
    renderExpire();
    const key = `${s.account}|${s.plan_type}`;
    if (autoLoadedKey !== key) {
      autoLoadedKey = key;
      loadAll();
    }
  } else {
    autoLoadedKey = null;
    $("expireLabel").classList.add("hidden");
  }

  // 状态迁移：waiting_login / expired / launching 都是正常流程，只用界面文字提示；
  // 只有真正失败（failed）才弹一次错误框，且同一原因不重复弹。
  if (s.status === "failed" && prevStatus && prevStatus !== "failed" && s.message && s.message !== lastFailedMessage) {
    lastFailedMessage = s.message;
    showErrorDialog(s.message);
  }
  if (s.status !== "failed") lastFailedMessage = null;
  prevStatus = s.status;
}

async function refreshState(quiet = false) {
  try {
    appState = await invoke("app_state");
    renderState();
    return appState;
  } catch (e) {
    if (!quiet) showErrorDialog(e);
    return null;
  }
}

/// 判断错误是否与登录凭证相关（CSRF 待刷新/会话暂不可用等），这类错误只做界面提示
function isAuthishMessage(e) {
  const s = String(e);
  return /登录|凭证|CSRF|csrf|未认证|AuthRequired|AuthExpired/.test(s);
}

/// 临时故障（网络/限流/5xx/CDP）：保留数据与凭证，只在界面提示，不弹模态框
function isTempMessage(e) {
  const s = String(e);
  return /网络|超时|HTTP (429|5\d\d)|CDP|浏览器|连接被|connection/i.test(s);
}

/// 登录态不可用时清空界面数据与托盘用量（不弹任何提示）
function clearDataViews() {
  usageLoaded = false;
  modelsLoaded = false;
  latestModels = [];
  subscription = null;
  $("expireLabel").classList.add("hidden");
  $("usageGrid").innerHTML = '<div class="placeholder">未登录，暂无用量数据</div>';
  $("modelGrid").innerHTML = '<div class="placeholder">未登录，暂无模型列表</div>';
  $("modelHero").classList.add("hidden");
  invoke("sync_tray_usage", {
    usage: { plan_type: "", account: "", region: "", windows: [], has_reward: false, alerts: [] },
  }).catch(() => {});
}

async function loadAll() {
  await Promise.allSettled([loadUsage(), loadModels(), loadSubscription()]);
}

/* ---------- 套餐到期时间（读取自控制台订阅页，后端缓存 10 分钟） ---------- */

let subscription = null;

const CREDITS_DOC_URL = "https://docs.volcengine.com/docs/ark/agent-plan-personal-afp-credits-billing-rules?lang=zh";

function renderExpire() {
  const el = $("expireLabel");
  if (!subscription || !subscription.end_at) {
    el.classList.add("hidden");
    return;
  }
  const left = subscription.end_at - Date.now();
  const expired = left <= 0;
  el.textContent = `${expired ? "已到期" : "到期"} ${fmtTime(subscription.end_at)}`;
  el.title = `套餐 ${subscription.plan_type || "-"}${subscription.period ? " · " + subscription.period : ""}${
    subscription.auto_renew ? " · 自动续费" : ""
  }`;
  el.classList.toggle("expired", expired);
  el.classList.toggle("expire-soon", !expired && left < 7 * 86400000);
  el.classList.remove("hidden");
}

async function loadSubscription() {
  try {
    const info = await invoke("get_subscription");
    // 失败/冷却期返回 null：保留上次成功获取的到期信息，避免一次刷新失败就抹掉已显示的 chip
    if (info) subscription = info;
  } catch {
    /* 保留上次值 */
  }
  renderExpire();
}

/* 用系统默认浏览器打开火山引擎官方页面（后端校验域名白名单） */
function openExternal(url) {
  invoke("open_url", { url }).catch((e) => showErrorDialog(e));
}

/* ---------- 用量告警 ---------- */

/* 告警不再弹通知/横幅：超标窗口由 renderUsage 在卡片上以红色标记呈现。 */

/* ---------- 用量 ---------- */

let usageLoaded = false;
let usageTs = null;

function relUpdated() {
  if (!usageTs) return "";
  const s = Math.floor((Date.now() - usageTs) / 1000);
  if (s < 15) return "刚刚更新";
  if (s < 90) return "1 分钟前更新";
  return `${Math.round(s / 60)} 分钟前更新`;
}

function usageSkeleton(n = 3) {
  return Array.from({ length: n }, () => '<div class="usage-card sk"><div class="sk-line w40"></div><div class="sk-line w80"></div><div class="sk-bar"></div><div class="sk-line w60"></div></div>').join("");
}

/* 用量历史（localStorage，每小时一个点，保留 7 天）：用于趋势 sparkline */
const HIST_KEY = "arkplan.usageHistory.v1";

function loadHist() {
  try {
    return JSON.parse(localStorage.getItem(HIST_KEY)) || {};
  } catch {
    return {};
  }
}

function recordHist(view) {
  if (!view || !view.windows || !view.windows.length) return loadHist();
  const hist = loadHist();
  const bucket = Math.floor(Date.now() / 3600000);
  const cutoff = bucket - 168;
  for (const w of view.windows) {
    const arr = hist[w.key] || (hist[w.key] = []);
    const last = arr[arr.length - 1];
    if (last && last.t === bucket) {
      last.r = w.ratio;
      last.u = w.used;
    } else {
      arr.push({ t: bucket, r: w.ratio, u: w.used });
    }
    hist[w.key] = arr.filter((p) => p.t >= cutoff).slice(-169);
  }
  try {
    localStorage.setItem(HIST_KEY, JSON.stringify(hist));
  } catch {
    /* 存储写满时静默放弃 */
  }
  return hist;
}

function sparkSvg(points, color) {
  if (!points || points.length < 2) return "";
  const W = 120;
  const H = 26;
  const step = W / (points.length - 1);
  const coords = points.map(
    (p, i) => `${(i * step).toFixed(1)},${(H - 2 - Math.min(1, Math.max(0, p.r)) * (H - 4)).toFixed(1)}`
  );
  const [lx, ly] = coords[coords.length - 1].split(",").map(Number);
  return `<svg class="spark" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" aria-hidden="true"><polyline points="${coords.join(" ")}" fill="none" stroke="${color}" stroke-width="1.5" vector-effect="non-scaling-stroke"/><circle cx="${lx}" cy="${ly}" r="2" fill="${color}"/></svg>`;
}

async function loadUsage() {
  try {
    if (!usageLoaded) $("usageGrid").innerHTML = usageSkeleton();
    $("usageHint").textContent = "加载中…";
    const view = await invoke("get_usage");
    usageLoaded = true;
    usageTs = Date.now();
    const hist = recordHist(view);
    renderUsage(view, hist);
    invoke("sync_tray_usage", { usage: view }).catch(() => {});
    $("usageHint").textContent = relUpdated();
  } catch (e) {
    $("usageHint").textContent = "加载失败";
    // 凭证失效/未登录时界面已切到登录入口，属于状态变化而非异常，不弹错误框
    const st = await refreshState(true);
    // 只有确认已登出/未登录才清空数据；waiting_login、launching 等流程中保留现有数据
    if (st && (st.status === "expired" || st.status === "not_started")) {
      clearDataViews();
      return;
    }
    // 登录态相关的临时错误（CSRF 待刷新等）保留数据，只提示，不弹窗
    if (isAuthishMessage(e)) {
      $("usageHint").textContent = "需要刷新登录凭证，稍后自动重试";
      return;
    }
    if (isTempMessage(e)) {
      $("usageHint").textContent = "网络或服务暂不可用，稍后自动重试";
      return;
    }
    showErrorDialog(e);
  }
}

function renderUsage(view, hist = loadHist()) {
  const grid = $("usageGrid");
  grid.innerHTML = "";
  if (!view.windows.length) {
    grid.innerHTML = '<div class="placeholder">接口未返回用量窗口</div>';
    return;
  }
  // 超出阈值的窗口：在卡片上用角标与描边体现（替代原来的顶部红色横幅）
  const alertMap = new Map((view.alerts || []).map((a) => [a.key, a.threshold]));
  if (view.has_reward) {
    const reward = document.createElement("div");
    reward.className = "reward-tag";
    reward.textContent = "含奖励/赠送额度";
    grid.appendChild(reward);
  }
  for (const w of view.windows) {
    const ratio = Math.min(1, Math.max(0, w.ratio));
    // 剩余越少（使用率越高）越红：色相从 120（绿）连续过渡到 0（红），中间经黄
    const hue = Math.round(120 * (1 - ratio));
    const barBg = `linear-gradient(90deg, hsl(${hue}, 68%, 52%), hsl(${Math.max(0, hue - 18)}, 78%, 44%))`;
    const pctColor = `hsl(${hue}, 70%, 40%)`;
    const spark = sparkSvg(hist[w.key], `hsl(${hue}, 62%, 48%)`);
    const over = alertMap.has(w.key);
    const card = document.createElement("div");
    card.className = "usage-card" + (over ? " over" : "");
    card.innerHTML = `
      <div class="u-head">
        <span class="u-title">${escapeHtml(w.label)}${over ? '<span class="u-badge">超阈值</span>' : ""}</span>
        <span class="u-pct" style="color:${pctColor}">${fmtPercent(w.ratio)}</span>
      </div>
      <div class="u-num">${fmt(w.used)} <small>/ ${fmt(w.quota)}</small></div>
      <div class="bar"><i style="width:${(ratio * 100).toFixed(2)}%;background:${barBg}"></i></div>
      ${spark ? `<div class="u-spark" title="近 7 天用量趋势（每小时一点）">${spark}</div>` : ""}
      <div class="u-meta">
        <span>剩余 ${fmt(w.remaining)}${w.quota > 0 && w.used > w.quota ? "（已超额）" : ""}</span>
        <span>${fmtTime(w.reset_at)}${relative(w.reset_at) ? " · " + relative(w.reset_at) : ""}</span>
      </div>`;
    grid.appendChild(card);
  }
}

/* ---------- 模型 ---------- */

let modelsLoaded = false;
/** 抵扣系数元信息（数据时间 / 是否旧缓存） */
let creditsMeta = null;

async function loadCreditsMeta() {
  try {
    creditsMeta = await invoke("get_credits_meta");
  } catch {
    creditsMeta = null;
  }
}

function creditsSuffix() {
  if (!creditsMeta) return "";
  if (!creditsMeta.updated_at) return " · 系数获取失败";
  const d = new Date(creditsMeta.updated_at);
  const p = (n) => String(n).padStart(2, "0");
  const t = `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
  return ` · 系数 ${t}${creditsMeta.stale ? "（缓存）" : ""}`;
}

function creditPairText(p) {
  if (!p) return "-";
  // 紧凑写法：括号内为「含音频」时的系数（完整说明在 title 里）
  return p.audio != null ? `${p.base}/${p.audio}(音)` : `${p.base}`;
}

function creditLine(m) {
  if (m.credit) {
    const c = m.credit;
    const promo = c.promo
      ? `<span class="m-promo" title="${c.original != null ? `原抵扣系数 ${c.original}` : "限时折扣"}">限时</span>`
      : "";
    const audioTip = c.input.audio != null ? "；括号内为含音频系数" : "";
    return `<div class="m-credit" title="输入 ${creditPairText(c.input)}；输出 ${creditPairText(c.output)}${audioTip}">系数 入 <b>${creditPairText(
      c.input
    )}</b> · 出 <b>${creditPairText(c.output)}</b>${promo}</div>`;
  }
  if (m.credit_note) {
    return `<div class="m-credit muted" title="${escapeHtml(m.credit_note)}">系数 ${escapeHtml(m.credit_note)}</div>`;
  }
  return "";
}

function modelSkeleton(n = 6) {
  return Array.from({ length: n }, () => '<div class="model-card sk"><div class="sk-line w60"></div><div class="sk-line w80"></div><div class="sk-line w40"></div></div>').join("");
}

async function loadModels() {
  try {
    if (!modelsLoaded) $("modelGrid").innerHTML = modelSkeleton();
    $("modelHint").textContent = "加载中…";
    const models = await invoke("get_models");
    await loadCreditsMeta();
    modelsLoaded = true;
    latestModels = models;
    renderModels(models);
    renderHero(models);
    const current = models.find((m) => m.enabled);
    $("modelHint").textContent =
      (current ? `当前：${current.pretty_name || current.display_name || current.model_name || current.output_name}` : "") +
      creditsSuffix();
  } catch (e) {
    $("modelHint").textContent = "加载失败";
    const st = await refreshState(true);
    // 只有确认已登出/未登录才清空数据；waiting_login、launching 等流程中保留现有数据
    if (st && (st.status === "expired" || st.status === "not_started")) {
      clearDataViews();
      return;
    }
    if (isAuthishMessage(e)) {
      $("modelHint").textContent = "需要刷新登录凭证，稍后自动重试";
      return;
    }
    if (isTempMessage(e)) {
      $("modelHint").textContent = "网络或服务暂不可用，稍后自动重试";
      return;
    }
    showErrorDialog(e);
  }
}

/* ---------- 多模态 / 负载 / 品牌 ---------- */

const MODALITY_ORDER = ["text", "image", "video", "audio"];
const MODALITIES = {
  text: { label: "文本", icon: '<svg viewBox="0 0 16 16"><path d="M4.5 3.5h7M4.5 7h7M4.5 10.5h4.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" fill="none"/></svg>' },
  image: { label: "图像", icon: '<svg viewBox="0 0 16 16"><rect x="2" y="3" width="12" height="10" rx="1.5" stroke="currentColor" stroke-width="1.4" fill="none"/><circle cx="5.5" cy="6.5" r="1.2" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M3 11.6 7 8.2l2.6 2.2 2.4-2.2 1 1" stroke="currentColor" stroke-width="1.4" fill="none" stroke-linecap="round" stroke-linejoin="round"/></svg>' },
  video: { label: "视频", icon: '<svg viewBox="0 0 16 16"><rect x="2" y="4" width="12" height="8" rx="1.5" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M6.5 6.6v2.8l2.6-1.4z" fill="currentColor"/></svg>' },
  audio: { label: "音频", icon: '<svg viewBox="0 0 16 16"><path d="M3 6.5h2l3-3v9l-3-3H3z" fill="currentColor"/><path d="M10.2 5.6a2.8 2.8 0 0 1 0 4.8M12 4.2a4.8 4.8 0 0 1 0 7.6" stroke="currentColor" stroke-width="1.3" fill="none" stroke-linecap="round"/></svg>' },
};

/* 品牌 SVG 图标：DeepSeek/Kimi 来自 simple-icons，Doubao 来自 lobe-icons，智谱 GLM 来自 thesvg */
const BRANDS = {
  doubao: {
    color: "#1664ff",
    svg: '<svg viewBox="0 0 24 24"><path d="M5.31 15.756c.172-3.75 1.883-5.999 2.549-6.739-3.26 2.058-5.425 5.658-6.358 8.308v1.12C1.501 21.513 4.226 24 7.59 24a6.59 6.59 0 002.2-.375c.353-.12.7-.248 1.039-.378.913-.899 1.65-1.91 2.243-2.992-4.877 2.431-7.974.072-7.763-4.5l.002.001z" fill-opacity=".5"/><path d="M22.57 10.283c-1.212-.901-4.109-2.404-7.397-2.8.295 3.792.093 8.766-2.1 12.773a12.782 12.782 0 01-2.244 2.992c3.764-1.448 6.746-3.457 8.596-5.219 2.82-2.683 3.353-5.178 3.361-6.66a2.737 2.737 0 00-.216-1.084v-.002zM14.303 1.867C12.955.7 11.248 0 9.39 0 7.532 0 5.883.677 4.545 1.807 2.791 3.29 1.627 5.557 1.5 8.125v9.201c.932-2.65 3.097-6.25 6.357-8.307.5-.318 1.025-.595 1.569-.829 1.883-.801 3.878-.932 5.746-.706-.222-2.83-.718-5.002-.87-5.617h.001z"/><path d="M17.305 4.961a199.47 199.47 0 01-1.08-1.094c-.202-.213-.398-.419-.586-.622l-1.333-1.378c.151.615.648 2.786.869 5.617 3.288.395 6.185 1.898 7.396 2.8-1.306-1.275-3.475-3.487-5.266-5.323z" fill-opacity=".5"/></svg>',
  },
  deepseek: {
    color: "#4d6bfe",
    svg: '<svg viewBox="0 0 24 24"><path d="M23.748 4.651c-.254-.124-.364.113-.512.233-.051.04-.094.09-.137.137-.372.397-.806.657-1.373.626-.829-.046-1.537.214-2.163.848-.133-.782-.575-1.248-1.247-1.548-.352-.155-.708-.311-.955-.65-.172-.24-.219-.509-.305-.774-.055-.16-.11-.323-.293-.35-.2-.031-.278.136-.356.276-.313.572-.434 1.202-.422 1.84.027 1.436.633 2.58 1.838 3.393.137.094.172.187.129.323-.082.28-.18.553-.266.833-.055.179-.137.218-.328.14a5.5 5.5 0 0 1-1.737-1.179c-.857-.828-1.631-1.743-2.597-2.46a12 12 0 0 0-.689-.47c-.985-.957.13-1.743.387-1.836.27-.098.094-.433-.778-.428-.872.003-1.67.295-2.687.685a3 3 0 0 1-.465.136 9.6 9.6 0 0 0-2.883-.101c-1.885.21-3.39 1.1-4.497 2.622C.082 8.776-.231 10.854.152 13.02c.403 2.284 1.568 4.175 3.36 5.653 1.857 1.533 3.997 2.284 6.438 2.14 1.482-.085 3.132-.284 4.994-1.86.47.234.962.328 1.78.398.629.058 1.235-.031 1.705-.129.735-.155.684-.836.418-.961-2.155-1.004-1.682-.595-2.112-.926 1.095-1.295 2.768-3.598 3.284-6.733.05-.346.115-.834.108-1.114-.004-.171.035-.238.23-.257a4.2 4.2 0 0 0 1.545-.475c1.397-.763 1.96-2.016 2.093-3.517.02-.23-.004-.467-.247-.588M11.58 18.168c-2.088-1.642-3.101-2.183-3.52-2.16-.39.024-.32.472-.234.763.09.288.207.487.371.74.114.167.192.416-.113.603-.673.416-1.842-.14-1.897-.168-1.361-.801-2.5-1.86-3.301-3.306-.775-1.393-1.225-2.888-1.299-4.482-.02-.385.094-.522.477-.592a4.7 4.7 0 0 1 1.53-.038c2.131.311 3.946 1.264 5.467 2.774.868.86 1.525 1.887 2.202 2.89.72 1.066 1.494 2.082 2.48 2.915.348.291.626.513.892.677-.802.09-2.14.109-3.055-.615zm1.001-6.44a.306.306 0 0 1 .415-.287.3.3 0 0 1 .113.074.3.3 0 0 1 .086.214c0 .17-.136.307-.308.307a.303.303 0 0 1-.306-.307m3.11 1.596c-.2.081-.4.151-.591.16a1.25 1.25 0 0 1-.798-.254c-.274-.23-.47-.358-.551-.758a1.7 1.7 0 0 1 .015-.588c.07-.327-.007-.537-.238-.727-.188-.156-.426-.199-.689-.199a.6.6 0 0 1-.254-.078.253.253 0 0 1-.114-.358 1 1 0 0 1 .192-.21c.356-.202.767-.136 1.146.016.352.144.618.408 1.001.782.392.451.462.576.685.915.176.264.336.536.446.848.066.194-.02.353-.25.45"/></svg>',
  },
  kimi: {
    color: "#1f2329",
    svg: '<svg viewBox="0 0 24 24"><path d="M21.765.351C22.998.351 24 1.353 24 2.586S22.998 4.82 21.765 4.82h-1.974c-.15 0-.26-.12-.26-.26V2.586A2.237 2.237 0 0 1 21.765.35M9.41 13.388l8.447-8.377c.16-.16.07-.471-.14-.471h-4.55s-.1.02-.14.06l-9.099 9.029c-.14.14-.35.02-.35-.21V4.81c0-.15-.1-.27-.221-.27H.22c-.12 0-.22.12-.22.27v18.57c0 .15.1.27.22.27h3.137c.12 0 .22-.12.22-.27v-3.79c0-.08.03-.16.08-.21l2.826-2.796c.07-.07.16-.08.241-.03l7.546 5.551a8.9 8.9 0 0 0 4.018 1.493c.12.01.23-.11.23-.27V19.76c0-.14-.08-.25-.19-.26a5.8 5.8 0 0 1-2.355-.942l-6.533-4.73c-.14-.09-.15-.32-.03-.441"/></svg>',
  },
  glm: {
    color: "#3859ff",
    svg: '<svg viewBox="0 0 24 24"><path d="M11.991 23.503a.24.24 0 00-.244.248.24.24 0 00.244.249.24.24 0 00.245-.249.24.24 0 00-.22-.247l-.025-.001zM9.671 5.365a1.697 1.697 0 011.099 2.132l-.071.172-.016.04-.018.054c-.07.16-.104.32-.104.498-.035.71.47 1.279 1.186 1.314h.366c1.309.053 2.338 1.173 2.286 2.523-.052 1.332-1.152 2.38-2.478 2.327h-.174c-.715.018-1.274.64-1.239 1.368 0 .124.018.23.053.337.209.373.54.658.96.8.75.23 1.517-.125 1.9-.782l.018-.035c.402-.64 1.17-.96 1.92-.711.854.284 1.378 1.226 1.099 2.167a1.661 1.661 0 01-2.077 1.102 1.711 1.711 0 01-.907-.711l-.017-.035c-.2-.323-.463-.58-.851-.711l-.056-.018a1.646 1.646 0 00-1.954.746 1.66 1.66 0 01-1.065.764 1.677 1.677 0 01-1.989-1.279c-.209-.906.332-1.83 1.257-2.043a1.51 1.51 0 01.296-.035h.018c.68-.071 1.151-.622 1.116-1.333a1.307 1.307 0 00-.227-.693 2.515 2.515 0 01-.366-1.403 2.39 2.39 0 01.366-1.208c.14-.195.21-.444.227-.693.018-.71-.506-1.261-1.186-1.332l-.07-.018a1.43 1.43 0 01-.299-.07l-.05-.019a1.7 1.7 0 01-1.047-2.114 1.68 1.68 0 012.094-1.101zm-5.575 10.11c.26-.264.639-.367.994-.27.355.096.633.379.728.74.095.362-.007.748-.267 1.013-.402.41-1.053.41-1.455 0a1.062 1.062 0 010-1.482zm14.845-.294c.359-.09.738.024.992.297.254.274.344.665.237 1.025-.107.36-.396.634-.756.718-.551.128-1.1-.22-1.23-.781a1.05 1.05 0 01.757-1.26zm-.064-4.39c.314.32.49.753.49 1.206 0 .452-.176.886-.49 1.206-.315.32-.74.5-1.185.5-.444 0-.87-.18-1.184-.5a1.727 1.727 0 010-2.412 1.654 1.654 0 012.369 0zm-11.243.163c.364.484.447 1.128.218 1.691a1.665 1.665 0 01-2.188.923c-.855-.36-1.26-1.358-.907-2.228a1.68 1.68 0 011.33-1.038c.593-.08 1.183.169 1.547.652zm11.545-4.221c.368 0 .708.2.892.524.184.324.184.724 0 1.048a1.026 1.026 0 01-.892.524c-.568 0-1.03-.47-1.03-1.048 0-.579.462-1.048 1.03-1.048zm-14.358 0c.368 0 .707.2.891.524.184.324.184.724 0 1.048a1.026 1.026 0 01-.891.524c-.569 0-1.03-.47-1.03-1.048 0-.579.461-1.048 1.03-1.048zm10.031-1.475c.925 0 1.675.764 1.675 1.706s-.75 1.705-1.675 1.705-1.674-.763-1.674-1.705c0-.942.75-1.706 1.674-1.706zm-2.626-.684c.362-.082.653-.356.761-.718a1.062 1.062 0 00-.238-1.028 1.017 1.017 0 00-.996-.294c-.547.14-.881.7-.752 1.257.13.558.675.907 1.225.783zm0 16.876c.359-.087.644-.36.75-.72a1.062 1.062 0 00-.237-1.019 1.018 1.018 0 00-.985-.301 1.037 1.037 0 00-.762.717c-.108.361-.017.754.239 1.028.245.263.606.377.953.305l.043-.01zM17.19 3.5a.631.631 0 00.628-.64c0-.355-.279-.64-.628-.64a.631.631 0 00-.628.64c0 .355.28.64.628.64zm-10.38 0a.631.631 0 00.628-.64c0-.355-.28-.64-.628-.64a.631.631 0 00-.628.64c0 .355.279.64.628.64zm-5.182 7.852a.631.631 0 00-.628.64c0 .354.28.639.628.639a.63.63 0 00.627-.606l.001-.034a.62.62 0 00-.628-.64zm5.182 9.13a.631.631 0 00-.628.64c0 .355.279.64.628.64a.631.631 0 00.628-.64c0-.355-.28-.64-.628-.64zm10.38.018a.631.631 0 00-.628.64c0 .355.28.64.628.64a.631.631 0 00.628-.64c0-.355-.279-.64-.628-.64zm5.182-9.148a.631.631 0 00-.628.64c0 .354.279.639.628.639a.631.631 0 00.628-.64c0-.355-.28-.64-.628-.64zm-.384-4.992a.24.24 0 00.244-.249.24.24 0 00-.244-.249.24.24 0 00-.244.249c0 .142.122.249.244.249zM11.991.497a.24.24 0 00.245-.248A.24.24 0 0011.99 0a.24.24 0 00-.244.249c0 .133.108.236.223.247l.021.001zM2.011 6.36a.24.24 0 00.245-.249.24.24 0 00-.244-.249.24.24 0 00-.244.249.24.24 0 00.244.249zm0 11.263a.24.24 0 00-.243.248.24.24 0 00.244.249.24.24 0 00.244-.249.252.252 0 00-.244-.248zm19.995-.018a.24.24 0 00-.245.248.24.24 0 00.245.25.24.24 0 00.244-.25.252.252 0 00-.244-.248z"/></svg>',
  },
  auto: { color: "#9aa1ab", initial: "A" },
};

const LOAD_COLORS = { 1: "#2ea24e", 2: "#e6a23c", 3: "#d93026" };
const LOAD_LABELS = { 1: "低", 2: "中", 3: "高" };

function brandMeta(m) {
  const key = (m.display_name || m.model_name || "").split("-")[0].toLowerCase();
  if (BRANDS[key]) return BRANDS[key];
  const name = m.pretty_name || m.display_name || m.model_name || "";
  return { color: "#9aa1ab", initial: name ? name[0].toUpperCase() : "?" };
}

/* 品牌徽标：有官方 SVG 用 SVG，否则退回首字母 */
function brandHtml(m, extraCls = "") {
  const brand = brandMeta(m);
  const inner = brand.svg
    ? `<span class="m-brand-svg">${brand.svg}</span>`
    : escapeHtml(brand.initial || "?");
  return `<span class="m-brand ${extraCls}" style="background:${brand.color}">${inner}</span>`;
}

function modalityKeys(list) {
  const found = new Set();
  for (const s of list || []) {
    const t = String(s).toLowerCase();
    for (const k of MODALITY_ORDER) if (t.includes(k)) found.add(k);
  }
  return MODALITY_ORDER.filter((k) => found.has(k));
}

function modalityList(cap) {
  if (!cap) return [];
  return modalityKeys([...(cap.input_modalities || []), ...(cap.output_modalities || [])]);
}

function modalityTagsHtml(mods) {
  if (!mods.length) return '<span class="mod mod-none">—</span>';
  return mods
    .map((k) => `<span class="mod" title="${MODALITIES[k].label}">${MODALITIES[k].icon}<span>${MODALITIES[k].label}</span></span>`)
    .join("");
}

function loadBarsHtml(level) {
  const n = Math.max(0, Math.min(3, Number(level) || 0));
  const color = LOAD_COLORS[n];
  let html = '<div class="load-bars">';
  for (let i = 0; i < 6; i++) {
    const on = i < n * 2;
    html += `<i class="lb${on ? " on" : ""}"${on ? ` style="background:${color}"` : ""}></i>`;
  }
  return html + "</div>";
}

function fmtCtx(cw) {
  return cw >= 1000000 ? +(cw / 1000000).toFixed(1) + "M" : Math.round(cw / 1000) + "K";
}

function ovRow(k, v) {
  return `<div class="ov-row"><span>${escapeHtml(k)}</span><b>${escapeHtml(v)}</b></div>`;
}

function detailHtml(m) {
  const cap = m.model_capability;
  const load = m.load;
  const rows = [];
  if (m.description) rows.push(`<div class="ov-desc">${escapeHtml(m.description)}</div>`);
  if (cap) {
    if (cap.context_window) rows.push(ovRow("上下文窗口", fmtCtx(cap.context_window)));
    if (cap.max_input_tokens) rows.push(ovRow("最大输入", fmt(cap.max_input_tokens, 0) + " tokens"));
    if (cap.max_completion_tokens) rows.push(ovRow("最大输出", fmt(cap.max_completion_tokens, 0) + " tokens"));
    const inM = modalityKeys(cap.input_modalities).map((k) => MODALITIES[k].label).join(" / ");
    const outM = modalityKeys(cap.output_modalities).map((k) => MODALITIES[k].label).join(" / ");
    if (inM) rows.push(ovRow("输入模态", inM));
    if (outM) rows.push(ovRow("输出模态", outM));
  }
  if (load) {
    let lv = `等级 ${load.level} · 覆盖率 ${fmtPercent(load.coverage)}`;
    if (load.status === 2) lv += " · 暂不可用";
    rows.push(ovRow("负载", lv));
  }
  rows.push(ovRow("深度思考", m.enabled_thinking ? "支持" : "不支持"));
  rows.push(ovRow("ModelId", m.model_id));
  if (m.output_name && m.output_name !== m.model_id) rows.push(ovRow("OutputName", m.output_name));
  return rows.join("");
}

/* ---------- 详情浮窗 ---------- */

function showModelTip(card, m) {
  const tip = $("modelTip");
  tip.innerHTML = detailHtml(m);
  tip.classList.remove("hidden");
  positionTip(card);
}

function positionTip(card) {
  const tip = $("modelTip");
  const r = card.getBoundingClientRect();
  const tw = tip.offsetWidth;
  const th = tip.offsetHeight;
  let left = r.right + 8;
  if (left + tw > window.innerWidth - 8) left = Math.max(8, r.left - tw - 8);
  const top = Math.min(Math.max(8, r.top), window.innerHeight - th - 8);
  tip.style.left = left + "px";
  tip.style.top = top + "px";
}

function hideModelTip() {
  $("modelTip").classList.add("hidden");
}

function renderModels(models) {
  const grid = $("modelGrid");
  grid.innerHTML = "";
  if (!models.length) {
    grid.innerHTML = '<div class="placeholder">候选列表为空</div>';
    return;
  }

  for (const m of models) {
    const card = document.createElement("div");
    card.className = "model-card" + (m.enabled ? " selected" : "");

    const name = m.pretty_name || m.display_name || m.model_name || m.output_name || m.model_id;
    const mods = modalityList(m.model_capability);
    const load = m.load;
    const level = load ? Math.max(0, Math.min(3, Number(load.level) || 0)) : 0;

    let body = `
      <div class="m-head">
        ${brandHtml(m)}
        <span class="m-name" title="${escapeHtml(m.display_name || name)}">${escapeHtml(name)}</span>
        ${m.enabled ? '<span class="m-badge">当前</span>' : ""}
      </div>`;
    body += creditLine(m);
    if (mods.length) {
      body += `<div class="m-cap"><span class="m-label">多模态</span><div class="m-modalities">${modalityTagsHtml(mods)}</div></div>`;
    }
    if (load && level > 0) {
      body += `<div class="m-load"><span class="m-label">负载</span>${loadBarsHtml(level)}<span class="load-label">${LOAD_LABELS[level]}</span></div>`;
    }
    card.innerHTML = body;

    if (!m.enabled) {
      card.onclick = () => openSwitch(m);
      // 键盘可达：Enter/空格 触发切换
      card.tabIndex = 0;
      card.setAttribute("role", "button");
      card.setAttribute("aria-label", `切换到模型 ${name}`);
      card.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          openSwitch(m);
        }
      });
    }
    card.addEventListener("mouseenter", () => showModelTip(card, m));
    card.addEventListener("mouseleave", hideModelTip);
    grid.appendChild(card);
  }
}

/* 当前模型 Hero 卡片：面板顶部横幅式大卡，一眼看清当前状态 */function renderHero(models) {
  const hero = $("modelHero");
  // 默认不展示该卡片；仅在设置里打开时渲染（display:none 不占位）
  if (!showCurrentModel) {
    hero.classList.add("hidden");
    hero.innerHTML = "";
    return;
  }
  const cur = models.find((m) => m.enabled);
  if (!cur) {
    hero.classList.add("hidden");
    return;
  }
  const name = cur.pretty_name || cur.display_name || cur.model_name || cur.output_name || cur.model_id;
  const mods = modalityList(cur.model_capability);
  const load = cur.load;
  const level = load ? Math.max(0, Math.min(3, Number(load.level) || 0)) : 0;

  let sub = [];
  if (load && level > 0) sub.push(`负载 ${loadBarsHtml(level)} <span class="load-label">${LOAD_LABELS[level]}</span>`);
  if (mods.length) sub.push(modalityTagsHtml(mods));
  if (cur.enabled_thinking) sub.push('<span class="mod">深度思考</span>');

  hero.innerHTML = `
    <div class="hero-left">${brandHtml(cur, "lg")}</div>
    <div class="hero-main">
      <div class="hero-name"><span class="hero-title">${escapeHtml(name)}</span><span class="m-badge">当前模型</span></div>
      <div class="hero-sub">${sub.join('<span class="hero-dot">·</span>')}</div>
    </div>`;
  hero.classList.remove("hidden");
}

function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

/* ---------- 切换流程 ---------- */

let switchBusy = false;

async function openSwitch(model) {
  if (!appState || appState.status !== "ready") {
    showErrorDialog("请先完成登录后再切换模型");
    return;
  }
  if (switchBusy) return;
  switchBusy = true;
  // 设计约定：点击即切换，不做二次确认；预检负责并发一致性校验，失败才提示
  try {
    const p = await invoke("preflight_switch", { modelId: model.model_id });
    await invoke("apply_switch", { modelId: p.target.model_id });
    await loadModels();
    startVerify();
  } catch (e) {
    await loadModels();
    showErrorDialog(e);
  } finally {
    switchBusy = false;
  }
}

/* 托盘发起切换成功后，后端广播 models-changed：主窗口同步刷新模型列表并核验生效 */
window.__TAURI__.event.listen("models-changed", async () => {
  if (!appState || appState.status !== "ready") return;
  try {
    await loadModels();
    startVerify();
  } catch (e) {
    /* 刷新失败保留现有视图，等下次自动刷新 */
  }
});

function startVerify() {
  stopVerify();
  verifyActive = true;
  const started = Date.now();
  let wait = 5000;
  const tick = async () => {
    if (!verifyActive) return;
    try {
      const v = await invoke("verify_switch");
      if (v.state === "effective") {
        stopVerify();
        await loadModels();
        return;
      }
      if (v.state === "not_effective") {
        stopVerify();
        showErrorDialog(
          `超过 6 分钟仍未检测到目标模型生效。当前实际模型：${v.current ? v.current.name : "未知"}。可稍后手动刷新核对。`
        );
        await loadModels();
        return;
      }
    } catch (e) {
      stopVerify();
      showErrorDialog(`核验失败：${e}`);
      return;
    }
    if (started + 6 * 60 * 1000 < Date.now()) {
      stopVerify();
      return;
    }
    // 指数退避：5→10→20→30 秒，减少核验期间的列表请求与限流风险
    wait = Math.min(wait * 2, 30000);
    verifyTimer = setTimeout(tick, wait);
  };
  verifyTimer = setTimeout(tick, wait);
}

let verifyActive = false;

function stopVerify() {
  verifyActive = false;
  if (verifyTimer) {
    clearTimeout(verifyTimer);
    verifyTimer = null;
  }
}

/* ---------- 登录 ---------- */

async function onStartLogin() {
  $("btnLogin").disabled = true;
  try {
    const s = await invoke("start_login");
    appState = s;
    renderState();
  } catch (e) {
    showErrorDialog(e);
  } finally {
    $("btnLogin").disabled = false;
  }
  startLoginPolling();
}

function startLoginPolling() {
  if (loginTimer) clearInterval(loginTimer);
  const started = Date.now();
  loginTimer = setInterval(async () => {
    if (Date.now() - started > 10 * 60 * 1000) {
      clearInterval(loginTimer);
      loginTimer = null;
      return;
    }
    try {
      const s = await invoke("check_login");
      appState = s;
      renderState();
      if (s.status === "ready") {
        clearInterval(loginTimer);
        loginTimer = null;
        loadAll();
      }
    } catch (e) {
      /* 轮询期间忽略瞬时错误 */
    }
  }, 3000);
}

async function onCheckLogin() {
  $("btnCheck").disabled = true;
  try {
    const s = await invoke("check_login");
    appState = s;
    renderState();
    if (s.status === "ready") {
      loadAll();
    }
  } catch (e) {
    showErrorDialog(e);
  } finally {
    $("btnCheck").disabled = false;
  }
}

/* ---------- 告警阈值设置 ---------- */

async function openThresholds() {
  try {
    // 用当前用量视图里已带出的阈值（core 会把超阈窗口信息算好）；
    // 阈值本身以 settings 为准，从一次 usage 的 alerts 只能看到触发项，
    // 所以这里直接读取后端设置的镜像：把最近一次 loadUsage 的 view 传给后端不值得，
    // 简化做法：让后端在 get_usage 时附带 thresholds。此处改为从 settings 读。
    const s = await invoke("app_state");
    const th = s.usage_thresholds || {};
    $("th5h").value = Math.round((th["5h"] || 0) * 100);
    $("thWeek").value = Math.round((th.week || 0) * 100);
    $("thMonth").value = Math.round((th.month || 0) * 100);
    $("thresholdModal").classList.remove("hidden");
  } catch (e) {
    showErrorDialog(e);
  }
}

async function saveThresholds() {
  const read = (id) => {
    const v = Number($(id).value);
    if (Number.isNaN(v) || v < 0 || v > 100) return 0;
    return v / 100;
  };
  const map = {
    "5h": read("th5h"),
    week: read("thWeek"),
    month: read("thMonth"),
  };
  try {
    await invoke("set_usage_thresholds", { thresholds: map });
    $("thresholdModal").classList.add("hidden");
    // 成功静默；立即按新阈值重新判断一次
    loadUsage();
  } catch (e) {
    showErrorDialog(e);
  }
}

/* ---------- 开机自启 ---------- */

let autostartOn = false;

function renderAutostart() {
  $("miAutostartState").textContent = autostartOn ? "开" : "关";
}

async function loadAutostart() {
  try {
    autostartOn = await invoke("get_autostart");
  } catch (e) {
    autostartOn = false;
  }
  renderAutostart();
}

async function toggleAutostart() {
  try {
    autostartOn = await invoke("set_autostart", { enabled: !autostartOn });
    renderAutostart();
    closeSettings();
  } catch (e) {
    showErrorDialog(`设置开机自启失败：${e}`);
  }
}

/* ---------- 登录凭证持久化 ---------- */

let persistAuthOn = false;

function renderPersistAuth() {
  $("miPersistAuthState").textContent = persistAuthOn ? "开" : "关";
}

async function loadPersistAuth() {
  try {
    persistAuthOn = await invoke("get_persist_auth");
  } catch (e) {
    persistAuthOn = false;
  }
  renderPersistAuth();
}

async function togglePersistAuth() {
  try {
    persistAuthOn = await invoke("set_persist_auth", { on: !persistAuthOn });
    renderPersistAuth();
    closeSettings();
  } catch (e) {
    showErrorDialog(`设置登录凭证持久化失败：${e}`);
  }
}

/* ---------- 退出时保留浏览器 ---------- */

let keepBrowserOn = false;

function renderKeepBrowser() {
  $("miKeepBrowserState").textContent = keepBrowserOn ? "开" : "关";
}

async function loadKeepBrowser() {
  try {
    keepBrowserOn = await invoke("get_keep_browser_on_quit");
  } catch (e) {
    keepBrowserOn = false;
  }
  renderKeepBrowser();
}

async function toggleKeepBrowser() {
  try {
    keepBrowserOn = await invoke("set_keep_browser_on_quit", { on: !keepBrowserOn });
    renderKeepBrowser();
    closeSettings();
  } catch (e) {
    showErrorDialog(`设置「退出时保留浏览器」失败：${e}`);
  }
}

/* ---------- 网络代理 ---------- */

let proxyStatus = null;

function renderProxyState() {
  const el = $("miProxyState");
  if (!el) return;
  if (!proxyStatus || !proxyStatus.enabled) {
    el.textContent = "关";
  } else if (proxyStatus.source === "system") {
    el.textContent = "系统";
  } else if (proxyStatus.source === "manual") {
    el.textContent = "开";
  } else {
    el.textContent = "未生效";
  }
}

async function loadProxy() {
  try {
    proxyStatus = await invoke("get_proxy");
  } catch (e) {
    proxyStatus = null;
  }
  renderProxyState();
}

function proxyEffectiveText(st) {
  if (!st) return "";
  if (!st.enabled) return "当前：直连";
  if (st.effective) {
    return `当前：${st.effective}（${st.source === "system" ? "系统代理" : "自定义"}）`;
  }
  return `当前：直连（${st.message}）`;
}

async function openProxy() {
  try {
    proxyStatus = await invoke("get_proxy");
  } catch (e) {
    showErrorDialog(e);
    return;
  }
  $("proxyEnabled").checked = !!proxyStatus.enabled;
  $("proxyUrl").value = proxyStatus.url || "";
  $("proxyEffective").textContent = proxyEffectiveText(proxyStatus);
  $("proxyModal").classList.remove("hidden");
}

async function saveProxy() {
  const enabled = $("proxyEnabled").checked;
  const url = $("proxyUrl").value.trim();
  try {
    proxyStatus = await invoke("set_proxy", { enabled, url });
    renderProxyState();
    $("proxyModal").classList.add("hidden");
    // 代理变更后立即刷新一次，确认新链路可用
    if (appState && appState.status === "ready") loadAll();
  } catch (e) {
    showErrorDialog(`保存代理设置失败：${e}`);
  }
}

/* ---------- 当前模型卡片显隐 ---------- */

async function loadShowCurrentModel() {
  try {
    showCurrentModel = await invoke("get_show_current_model");
  } catch (e) {
    showCurrentModel = false;
  }
  renderShowCurrent();
  renderHero(latestModels);
}

function renderShowCurrent() {
  $("miShowCurrentState").textContent = showCurrentModel ? "显示" : "隐藏";
}

async function toggleShowCurrentModel() {
  const next = !showCurrentModel;
  try {
    await invoke("set_show_current_model", { show: next });
    showCurrentModel = next;
    renderShowCurrent();
    renderHero(latestModels);
  } catch (e) {
    showErrorDialog(`设置当前模型卡片失败：${e}`);
  }
}

/* ---------- 退出登录 ---------- */

async function onLogout() {
  try {
    await invoke("logout");
  } catch (e) {
    showErrorDialog(`退出登录失败：${e}`);
    return;
  }
  // 停止后台轮询/核验：否则退出后 loginTimer 会把状态改回 waiting_login，verifyTimer 会弹核验失败
  stopVerify();
  if (loginTimer) {
    clearInterval(loginTimer);
    loginTimer = null;
  }
  // 静默回到未登录：清空数据、托盘用量置空、刷新状态
  clearDataViews();
  await refreshState(true);
}

/* ---------- 切换记录 ---------- */

async function openAudit() {
  try {
    const items = await invoke("audit_log", { limit: 50 });
    const body = $("auditBody");
    body.innerHTML = "";
    if (!items.length) {
      body.innerHTML = '<div class="placeholder">还没有切换记录</div>';
    }
    const eventName = { switch_request: "提交切换", switch_accepted: "服务端已受理", switch_effective: "已生效" };
    for (const it of items) {
      const div = document.createElement("div");
      const ev = it.event || "";
      div.className = "audit-item " + String(ev).replace(/_/g, "-");
      const time = it.ts ? new Date(Number(it.ts)).toLocaleString() : "-";
      const model = it.model || it.to;
      const from = it.from ? `${it.from.name} → ` : "";
      const detail = model ? `${from}${model.name}（${model.model_id}）` : (it.requestId ? `RequestId ${it.requestId}` : "");
      div.innerHTML = `<div class="a-head"><b>${escapeHtml(eventName[ev] || ev)}</b><span>${escapeHtml(time)}</span></div>
        <div>${escapeHtml(detail || "")}</div>`;
      body.appendChild(div);
    }
    $("auditModal").classList.remove("hidden");
  } catch (e) {
    showErrorDialog(e);
  }
}

/* ---------- 主题 ---------- */

const THEME_CYCLE = ["auto", "light", "dark"];
const THEME_LABEL = { auto: "跟随系统", light: "浅色", dark: "深色" };
const darkMq = window.matchMedia("(prefers-color-scheme: dark)");
let themeMode = localStorage.getItem("arkplan.theme") || "auto";

function resolvedTheme() {
  return themeMode === "auto" ? (darkMq.matches ? "dark" : "light") : themeMode;
}

function applyTheme() {
  document.documentElement.dataset.theme = resolvedTheme();
  $("miThemeState").textContent = THEME_LABEL[themeMode];
}

function cycleTheme() {
  themeMode = THEME_CYCLE[(THEME_CYCLE.indexOf(themeMode) + 1) % THEME_CYCLE.length];
  localStorage.setItem("arkplan.theme", themeMode);
  applyTheme();
}

darkMq.addEventListener("change", () => {
  if (themeMode === "auto") applyTheme();
});

/* ---------- 设置下拉菜单 ---------- */

function openSettings() {
  $("settingsMenu").classList.remove("hidden");
  $("btnSettings").setAttribute("aria-expanded", "true");
}

function closeSettings() {
  $("settingsMenu").classList.add("hidden");
  $("btnSettings").setAttribute("aria-expanded", "false");
}

function toggleSettings() {
  if ($("settingsMenu").classList.contains("hidden")) openSettings();
  else closeSettings();
}

document.addEventListener("click", (e) => {
  const wrap = document.querySelector(".menu-wrap");
  if (!wrap.contains(e.target)) closeSettings();
});

/* ---------- 刷新（合并用量 + 模型 + 托盘） ---------- */

let refreshing = false;

async function onRefreshAll() {
  if (refreshing) return;
  refreshing = true;
  const btn = $("btnRefreshAll");
  btn.disabled = true;
  $("refreshSpin").classList.remove("hidden");
  try {
    await loadAll();
  } finally {
    refreshing = false;
    btn.disabled = appState ? appState.status !== "ready" : false;
    $("refreshSpin").classList.add("hidden");
  }
}

/* ---------- 弹窗通用：Esc 关闭 + 焦点管理 ---------- */

const MODAL_IDS = ["thresholdModal", "auditModal", "proxyModal"];

function anyModalOpen() {
  return MODAL_IDS.some((id) => !$(id).classList.contains("hidden"));
}

document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  if (! $("settingsMenu").classList.contains("hidden")) {
    closeSettings();
    return;
  }
  for (const id of MODAL_IDS) {
    if (!$(id).classList.contains("hidden")) {
      $(id).classList.add("hidden");
      return;
    }
  }
  hideModelTip();
});

// modal 内 Tab 循环（轻量 focus trap）
document.addEventListener("keydown", (e) => {
  if (e.key !== "Tab" || !anyModalOpen()) return;
  const openId = MODAL_IDS.find((id) => !$(id).classList.contains("hidden"));
  const dlg = $(openId).querySelector(".dialog");
  const focusables = dlg.querySelectorAll("button, input, [tabindex]:not([tabindex='-1'])");
  if (!focusables.length) return;
  const first = focusables[0];
  const last = focusables[focusables.length - 1];
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
});

/* ---------- 绑定 ---------- */

applyTheme();
$("btnLogin").onclick = onStartLogin;
$("btnCheck").onclick = onCheckLogin;
$("btnRefreshAll").onclick = onRefreshAll;
$("btnOpenConsole").onclick = () => {
  const region = (appState && appState.region) || "cn-beijing";
  openExternal(`https://console.volcengine.com/ark/region:${region}/subscription/agent-plan`);
};
$("btnOpenCredits").onclick = () => openExternal(CREDITS_DOC_URL);
$("modelGrid").addEventListener("scroll", hideModelTip);

$("btnSettings").onclick = (e) => {
  e.stopPropagation();
  toggleSettings();
};
$("miThresholds").onclick = () => {
  closeSettings();
  openThresholds();
};
$("miAudit").onclick = () => {
  closeSettings();
  openAudit();
};
$("miProxy").onclick = () => {
  closeSettings();
  openProxy();
};
$("miAutostart").onclick = toggleAutostart;
$("miPersistAuth").onclick = togglePersistAuth;
$("miKeepBrowser").onclick = toggleKeepBrowser;
$("miShowCurrent").onclick = toggleShowCurrentModel;
$("miLogout").onclick = onLogout;
$("miTheme").onclick = cycleTheme;

$("auditClose").onclick = () => $("auditModal").classList.add("hidden");
$("auditModal").addEventListener("click", (e) => {
  if (e.target === $("auditModal")) $("auditModal").classList.add("hidden");
});
$("thCancel").onclick = () => $("thresholdModal").classList.add("hidden");
$("thSave").onclick = saveThresholds;
$("proxyCancel").onclick = () => $("proxyModal").classList.add("hidden");
$("proxySave").onclick = saveProxy;
$("proxyModal").addEventListener("click", (e) => {
  if (e.target === $("proxyModal")) $("proxyModal").classList.add("hidden");
});
$("thresholdModal").addEventListener("click", (e) => {
  if (e.target === $("thresholdModal")) $("thresholdModal").classList.add("hidden");
});
$("errorClose").onclick = () => $("errorModal").classList.add("hidden");
$("errorModal").addEventListener("click", (e) => {
  if (e.target === $("errorModal")) $("errorModal").classList.add("hidden");
});

/* 启动：先静默探测已有会话（不弹新窗口），再渲染 */
(async () => {
  // 探针期间给出过渡反馈，避免窗口刚出现时短暂显示误导性的「未登录」
  $("accountLabel").textContent = "校验中…";
  $("usageHint").textContent = "正在校验登录状态…";
  $("modelHint").textContent = "正在校验登录状态…";
  $("btnLogin").disabled = true;
  try {
    appState = await invoke("startup_probe");
  } catch (e) {
    appState = null;
  }
  if (!appState) await refreshState();
  renderState();
  loadAutostart();
  loadPersistAuth();
  loadKeepBrowser();
  loadProxy();
  loadShowCurrentModel();
})();

/* 就绪状态下每 60 秒自动刷新用量与模型 */
setInterval(() => {
  if (appState && appState.status === "ready") loadAll();
}, 60000);

/* 每 30 秒刷新「N 分钟前更新」相对时间 */
setInterval(() => {
  if (usageTs) $("usageHint").textContent = relUpdated();
}, 30000);
