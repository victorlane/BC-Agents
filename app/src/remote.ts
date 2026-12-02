import {
  remoteStatus, remoteStart, remoteStop, remoteConfigure, remotePair,
  remoteApprove, remoteRevoke, remoteAutostart, type RemoteStatus, type RemotePair,
} from "./api";
import { present } from "./newpopover";
import { showRemoteController } from "./remotecontrol";
import { tr } from "./i18n";
import { svgImageUrl } from "./untrusted";
import "./remote.css";

function button(text: string): HTMLButtonElement {
  return Object.assign(document.createElement("button"), {type: "button", className: "btn", textContent: text});
}

function statusLabel(s: RemoteStatus): string {
  if (!s.available) return tr("远程组件未安装", "Remote component not installed");
  if (!s.running) return s.managed ? tr("服务恢复中", "Service recovering") : tr("未启用", "Off");
  if (!s.compatible) return tr("服务需要更新", "Service needs an update");
  if (!s.relay) return tr("中继未配置", "Relay not set up");
  if (s.status?.state === "online") return tr("中继已连接", "Relay connected");
  return s.status?.state === "offline" ? s.status.error ?? tr("中继暂时离线", "Relay offline for now") : tr("正在连接中继", "Connecting to relay");
}

export class RemoteButton {
  readonly element = document.createElement("button");

  constructor() {
    this.element.className = "icon-btn remote-button";
    this.element.title = tr("远程连接", "Remote Connection");
    this.element.setAttribute("aria-label", tr("远程连接", "Remote Connection"));
    this.element.innerHTML = '<svg width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="2" y="3" width="14" height="10" rx="1.5"/><path d="M6 16h6M9 13v3M6 8h6m-2-2 2 2-2 2"/></svg>';
    const resume = document.createElement("span"); resume.className = "remote-button-resume"; resume.textContent = tr("展开远程", "Show Remote");
    this.element.append(resume);
    this.element.addEventListener("click", () => showRemoteController(this.element, () => this.showHostSettings(), value => {this.element.dataset.online = String(value);}));
  }

  private showHostSettings(): void {
    const pop = document.createElement("section");
    pop.className = "popup remote-pop";
    pop.setAttribute("role", "dialog");
    pop.setAttribute("aria-label", tr("本机被控设置", "Remote Access to This Mac"));
    const head = document.createElement("div");
    head.className = "remote-head";
    const title = Object.assign(document.createElement("strong"), {textContent: tr("本机被控设置", "Remote Access to This Mac")});
    const toggle = button(tr("启用", "Turn On"));
    head.append(title, toggle);
    const state = Object.assign(document.createElement("p"), {className: "remote-state", textContent: tr("正在读取", "Loading")});
    state.setAttribute("aria-live", "polite");
    const error = Object.assign(document.createElement("p"), {className: "remote-error", hidden: true});
    error.setAttribute("role", "alert");
    const update = button(tr("接管后台运行", "Take Over Background Service"));
    update.hidden = true;
    const form = document.createElement("form");
    form.className = "remote-form";
    const relay = Object.assign(document.createElement("input"), {type: "url", placeholder: "https://…", required: true, autocomplete: "off"});
    const token = Object.assign(document.createElement("input"), {type: "password", autocomplete: "off", placeholder: tr("首次设置时填写", "Required the first time")});
    const field = (name: string, input: HTMLInputElement) => {
      const label = document.createElement("label");
      label.append(Object.assign(document.createElement("span"), {textContent: name}), input);
      return label;
    };
    const save = button(tr("保存", "Save"));
    save.type = "submit";
    form.append(field(tr("中继地址", "Relay URL"), relay), field(tr("接入凭证", "Access token"), token), save);
    const login = document.createElement("label");
    login.className = "remote-login";
    const autostart = Object.assign(document.createElement("input"), {type: "checkbox"});
    login.append(autostart, tr("登录后启动", "Start at login"));
    const pair = button(tr("配对设备", "Pair Device"));
    const qr = Object.assign(document.createElement("div"), {className: "remote-qr", hidden: true});
    const devices = Object.assign(document.createElement("div"), {className: "remote-devices"});
    const note = Object.assign(document.createElement("p"), {className: "remote-note", textContent: tr("授权设备可操作本机全部BC Agents会话。保持BC Agents打开，并在杯子菜单选择「保持运行」。",
      "Authorized devices can control every BC Agents conversation on this Mac. Keep BC Agents open and choose \"Stay Awake\" in the cup menu.")});
    pop.append(head, state, update, error, form, login, pair, qr, devices, note);
    if (!present(this.element, "remote-host", pop, {suspended: true})) return;

    let status: RemoteStatus | null = null;
    let busy = false;
    let reading = false;
    let formLoaded = false;
    let shownDevices = "";
    let pairing: RemotePair | null = null;
    const place = () => {
      const rect = this.element.getBoundingClientRect();
      pop.style.top = "auto";
      pop.style.bottom = `${Math.max(4, window.innerHeight - rect.top + 4)}px`;
      pop.style.left = `${Math.max(4, Math.min(rect.left, window.innerWidth - pop.offsetWidth - 4))}px`;
    };
    let qrUrl = "";
    const clearPair = () => {
      pairing = null; qr.replaceChildren(); qr.hidden = true;
      if (qrUrl) URL.revokeObjectURL(qrUrl);
      qrUrl = "";
    };
    const paint = () => {
      if (!status) { toggle.disabled = true; save.disabled = true; autostart.disabled = true; pair.disabled = true; return; }
      const s = status;
      const active = s.running || s.managed;
      state.textContent = statusLabel(s);
      state.title = s.status?.error ?? "";
      toggle.textContent = active ? tr("停用", "Turn Off") : tr("启用", "Turn On");
      toggle.disabled = busy || !s.available;
      save.disabled = busy || !s.available;
      autostart.checked = s.autostart;
      autostart.disabled = busy || !s.running || !s.managed;
      pair.disabled = busy || !s.running || !s.relay || !s.compatible;
      update.hidden = !s.running || (s.managed && s.compatible);
      update.textContent = s.compatible ? tr("接管后台运行", "Take Over Background Service") : tr("更新远程服务", "Update Remote Service");
      update.disabled = busy;
      if (!formLoaded) { relay.value = s.relay ?? ""; formLoaded = true; }
      token.placeholder = s.relay ? tr("留空保留现有凭证", "Leave empty to keep the current token") : tr("首次设置时填写", "Required the first time");
      if (!active) clearPair();
      const deviceKey = JSON.stringify([s.devices, s.pending]);
      if (deviceKey !== shownDevices) {
        shownDevices = deviceKey;
        devices.replaceChildren();
        if (s.pending.length) {
          devices.append(Object.assign(document.createElement("div"), {className: "remote-label", textContent: tr("待批准", "Needs Approval")}));
          for (const request of s.pending) {
            const row = document.createElement("div"); row.className = "remote-device";
            const approve = button(tr("批准", "Approve"));
            approve.addEventListener("click", () => void change(async () => { await remoteApprove(request.id); clearPair(); }));
            row.append(Object.assign(document.createElement("span"), {textContent: request.name}), approve);
            devices.append(row);
          }
        }
        devices.append(Object.assign(document.createElement("div"), {className: "remote-label", textContent: tr("已授权设备", "Authorized Devices")}));
        if (!s.devices.length) devices.append(Object.assign(document.createElement("p"), {className: "remote-note", textContent: tr("暂无设备", "No devices yet")}));
        for (const device of s.devices) {
          const row = document.createElement("div"); row.className = "remote-device";
          row.append(Object.assign(document.createElement("span"), {textContent: device.name}));
          if (device.revoked) row.append(Object.assign(document.createElement("span"), {className: "remote-note", textContent: tr("已撤销", "Revoked")}));
          else {
            const revoke = button(tr("撤销", "Revoke"));
            revoke.addEventListener("click", () => void change(() => remoteRevoke(device.id)));
            row.append(revoke);
          }
          devices.append(row);
        }
      }
      devices.querySelectorAll("button").forEach(b => { b.disabled = busy; });
      if (pairing && pairing.expires <= Date.now() / 1000) {
        clearPair(); qr.hidden = false;
        qr.textContent = tr("配对码已过期，请重新生成。", "The pairing code expired. Generate a new one.");
      }
      place();
    };
    const refresh = async () => {
      if (reading) return;
      reading = true;
      try { status = await remoteStatus(); paint(); }
      finally { reading = false; }
    };
    const showError = (e: unknown) => { error.textContent = String(e); error.hidden = false; };
    const change = async (action: () => Promise<unknown>) => {
      if (busy) return;
      busy = true; error.hidden = true; paint();
      try { await action(); await refresh(); }
      catch (e) { showError(e); }
      finally { busy = false; paint(); }
    };
    form.addEventListener("submit", e => {
      e.preventDefault();
      void change(async () => {
        await remoteConfigure(relay.value.trim(), token.value.trim());
        token.value = ""; clearPair();
      });
    });
    toggle.addEventListener("click", () => void change(status?.running || status?.managed ? remoteStop : remoteStart));
    update.addEventListener("click", () => void change(remoteStart));
    autostart.addEventListener("change", () => {
      const enabled = autostart.checked;
      void change(() => remoteAutostart(enabled));
    });
    pair.addEventListener("click", () => void change(async () => {
      const next = await remotePair();
      clearPair();
      pairing = next;
      qr.hidden = false;
      // An <img> renders the SVG as a picture: nothing in it can run in, or reach into, the app's own document.
      qrUrl = svgImageUrl(pairing.svg);
      qr.append(Object.assign(document.createElement("img"), {className: "remote-qr-code", src: qrUrl, alt: tr("配对二维码", "Pairing QR code")}));
      const address = Object.assign(document.createElement("input"), {type: "text", value: pairing.url, readOnly: true});
      address.setAttribute("aria-label", tr("配对地址", "Pairing address")); address.className = "remote-pair-address";
      qr.append(address, Object.assign(document.createElement("p"), {className: "remote-note", textContent: tr("在控制端 BC Agents 粘贴配对地址，或用手机扫码。十分钟内在这里批准。",
        "Paste the pairing address into BC Agents on the controlling device, or scan the code with a phone. Approve it here within ten minutes.")}));
    }));
    paint(); place();
    void refresh().catch(showError);
    const timer = window.setInterval(() => {
      if (!pop.isConnected) { window.clearInterval(timer); window.removeEventListener("resize", place); clearPair(); return; }
      if (!busy) void refresh().catch(showError);
    }, 2000);
    window.addEventListener("resize", place);
  }
}
