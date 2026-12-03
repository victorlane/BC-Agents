//! Machines: the other computers running BC Agents that this one works with. Each joined machine with whether it
//! answers and how many conversations it has, and the requests to join it that this computer (approved there) may
//! approve or deny. Adding one: search the tailnet, ask, and wait while a person approves the request on that
//! machine or from another approved device; both screens show the same code. And whether this computer itself can
//! be reached over the tailnet.

use crate::page::{self, Look, PageEvent};
use bca_app_core::AppCore;
use bca_app_core::fleet::{self, JoinOutcome, JoinRequest, Peer, Resumable};
use bca_app_core::remote::RemoteMac;
use gpui::{AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// What one joined machine answered last.
#[derive(Clone, Default)]
struct Seen {
    online: Option<bool>,
    sessions: usize,
    requests: Vec<Value>,
    error: Option<String>,
}

pub struct MachinesPage {
    core: Arc<AppCore>,
    remote: Option<PathBuf>,
    macs: Vec<RemoteMac>,
    seen: HashMap<String, Seen>,
    peers: Option<Vec<Peer>>,
    searching: bool,
    joining: Option<(JoinRequest, JoinOutcome)>,
    exposure: Option<String>,
    /// Conversations from other machines that can continue here.
    resumable: Vec<Resumable>,
    /// A resume that found no checkout of its repository: offered a folder to choose.
    needs_folder: Option<Resumable>,
    /// Joining through a relay: the pairing address and the name to save the machine under.
    address: Entity<InputState>,
    address_name: Entity<InputState>,
    /// A pairing through a relay waiting for approval on the other machine.
    pairing: bool,
    busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<PageEvent> for MachinesPage {}

impl MachinesPage {
    pub fn new(core: Arc<AppCore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("https://relay…/h/…#pair=…"));
        let address_name = cx.new(|cx| InputState::new(window, cx).placeholder("Name for this machine"));
        let macs = core.remote_macs_load().unwrap_or_default();
        let remote = fleet::remote_bin();
        // Each machine every ten seconds while the page is open, and how this computer is reached.
        cx.spawn(async move |this, cx| {
            loop {
                let Some(page) = this.upgrade() else { return };
                let (core, remote, macs) = page.update(cx, |p, _| (p.core.clone(), p.remote.clone(), p.macs.clone()));
                let Some(remote) = remote else { return };
                let home = core.cfg.home.clone();
                let read = cx
                    .background_executor()
                    .spawn(async move {
                        let seen: HashMap<String, Seen> = macs
                            .iter()
                            .map(|mac| {
                                let seen = match fleet::agents(&home, &remote, mac) {
                                    Ok(agents) => Seen {
                                        online: Some(true),
                                        sessions: agents.iter().filter(|a| a["status"] != "exited").count(),
                                        requests: fleet::requests(&home, &remote, mac).unwrap_or_default(),
                                        error: None,
                                    },
                                    Err(e) => Seen { online: Some(false), error: Some(e), ..Seen::default() },
                                };
                                (mac.host.clone(), seen)
                            })
                            .collect();
                        (seen, fleet::exposure(&home, &remote).ok(), fleet::resumable(&home))
                    })
                    .await;
                let Some(page) = this.upgrade() else { return };
                page.update(cx, |p, cx| {
                    p.seen = read.0;
                    p.exposure = read.1;
                    p.resumable = read.2;
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(10)).await;
            }
        })
        .detach();
        MachinesPage {
            core,
            remote,
            macs,
            seen: HashMap::new(),
            peers: None,
            searching: false,
            joining: None,
            exposure: None,
            resumable: Vec::new(),
            needs_folder: None,
            address,
            address_name,
            pairing: false,
            busy: false,
            error: None,
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.searching = true;
        self.error = None;
        cx.notify();
        let macs = self.macs.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { fleet::discover(&macs) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.searching = false;
                match found {
                    Ok(peers) => p.peers = Some(peers),
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks `peer` to let this computer in, then follows the request until it is answered or lapses.
    fn ask(&mut self, peer: Peer, cx: &mut Context<Self>) {
        self.error = None;
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let name = fleet::this_computer_name();
            let asked = cx.background_executor().spawn(async move { fleet::request_join(&peer.url, &name) }).await;
            let Some(page) = this.upgrade() else { return };
            let request = match asked {
                Ok(request) => request,
                Err(e) => {
                    page.update(cx, |p, cx| {
                        p.busy = false;
                        p.error = Some(e.into());
                        cx.notify();
                    });
                    return;
                }
            };
            page.update(cx, |p, cx| {
                p.busy = false;
                p.joining = Some((request.clone(), JoinOutcome::Waiting));
                cx.notify();
            });
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let polled = request.clone();
                let outcome = cx.background_executor().spawn(async move { fleet::join_state(&polled) }).await;
                let Some(page) = this.upgrade() else { return };
                let done = page.update(cx, |p, cx| {
                    // Another request replaced this one.
                    if p.joining.as_ref().is_none_or(|(r, _)| r.code != request.code) {
                        return true;
                    }
                    let outcome = match outcome {
                        Ok(outcome) => outcome,
                        // A network hiccup: keep waiting.
                        Err(_) => return false,
                    };
                    let done = outcome != JoinOutcome::Waiting;
                    if let JoinOutcome::Joined(mac) = &outcome {
                        match p.core.remote_macs_save(mac.clone()) {
                            Ok(()) => {
                                p.macs = p.core.remote_macs_load().unwrap_or_default();
                                p.peers = None;
                                cx.emit(PageEvent::Refresh);
                            }
                            Err(e) => p.error = Some(e.into()),
                        }
                    }
                    p.joining = Some((request.clone(), outcome));
                    cx.notify();
                    done
                });
                if done {
                    return;
                }
            }
        })
        .detach();
    }

    /// Pairs through a relay pairing address, waiting while a person approves it on that machine.
    fn pair_with(&mut self, cx: &mut Context<Self>) {
        let (Some(remote), home) = (self.remote.clone(), self.core.cfg.home.clone()) else { return };
        let address = self.address.read(cx).value().trim().to_string();
        let name = self.address_name.read(cx).value().trim().to_string();
        if address.is_empty() || name.is_empty() {
            self.error = Some("Enter the pairing address and a name for the machine.".into());
            cx.notify();
            return;
        }
        self.pairing = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { fleet::pair_with(&home, &remote, &address, &name) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.pairing = false;
                match done {
                    Ok(_) => {
                        p.macs = p.core.remote_macs_load().unwrap_or_default();
                        cx.emit(PageEvent::Refresh);
                    }
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn forget(&mut self, mac: &RemoteMac, cx: &mut Context<Self>) {
        match self.core.remote_macs_forget(&mac.relay, &mac.host) {
            Ok(()) => self.macs.retain(|m| m.host != mac.host || m.relay != mac.relay),
            Err(e) => self.error = Some(e.into()),
        }
        cx.notify();
    }

    fn answer(&mut self, mac: RemoteMac, request: String, allow: bool, cx: &mut Context<Self>) {
        let (Some(remote), home) = (self.remote.clone(), self.core.cfg.home.clone()) else { return };
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let host = mac.host.clone();
            let done = cx
                .background_executor()
                .spawn(async move {
                    fleet::answer_request(&home, &remote, &mac, &request, allow)?;
                    fleet::requests(&home, &remote, &mac)
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                match done {
                    Ok(left) => p.seen.entry(host).or_default().requests = left,
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Continues `from` here, in `checkout` or a checkout BC Agents finds; opens the new conversation.
    fn continue_here(&mut self, from: Resumable, checkout: Option<PathBuf>, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        self.needs_folder = None;
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let wanted = from.clone();
            let done = cx.background_executor().spawn(async move { core.fleet_resume_here(&wanted, checkout.as_deref()) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                match done {
                    Ok(changed) => {
                        cx.emit(PageEvent::Refresh);
                        if let Some(agent) = changed.agent {
                            cx.emit(PageEvent::OpenAgent(agent));
                        }
                    }
                    Err(e) if e.starts_with("No checkout") => {
                        p.needs_folder = Some(from);
                        p.error = Some(e.into());
                    }
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for the folder of a checkout of the repository `from` came from, then continues there.
    fn choose_checkout(&mut self, from: Resumable, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use This Checkout".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| p.continue_here(from, Some(path), cx));
        })
        .detach();
    }

    fn resume_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut card = page::card(cx);
        if self.resumable.is_empty() {
            return card.child(page::note("None yet. Conversations on your machines appear here once a turn ends there.", cx)).into_any_element();
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        for r in &self.resumable {
            let online = self.seen.get(&r.host).and_then(|s| s.online) == Some(true);
            let age = now.saturating_sub(r.meta.created) / 60;
            let detail = format!(
                "{} · {} · checkpoint {} min ago{}",
                r.machine,
                r.meta.branch.clone().unwrap_or_else(|| "detached".into()),
                age,
                if online { " · still running there: this starts a second copy here" } else { "" }
            );
            let (go, choose) = (r.clone(), r.clone());
            let wants_folder = self.needs_folder.as_ref().is_some_and(|n| n.host == r.host && n.meta.agent == r.meta.agent);
            card = card.child(
                h_flex()
                    .gap(px(10.))
                    .child(v_flex().flex_1().min_w_0().child(div().font_weight(gpui::FontWeight::MEDIUM).child(r.meta.agent.clone())).child(page::note(detail, cx)))
                    .when(wants_folder, |row| {
                        row.child(page::button(SharedString::from(format!("choose-{}-{}", r.host, r.meta.agent)), "Choose Folder…", Look::Plain, !self.busy, cx, cx.listener(move |p, _, _, cx| {
                            p.choose_checkout(choose.clone(), cx)
                        })))
                    })
                    .child(page::button(SharedString::from(format!("continue-{}-{}", r.host, r.meta.agent)), "Continue Here", if online { Look::Plain } else { Look::Primary }, !self.busy, cx, cx.listener(move |p, _, _, cx| {
                        p.continue_here(go.clone(), None, cx)
                    }))),
            );
        }
        card.child(page::note(
            "Continuing restores the files as they were at the checkpoint in a new worktree (branch bca/resumed/…) and reopens the conversation. Work after the checkpoint stays on the other machine.",
            cx,
        ))
        .into_any_element()
    }

    fn set_exposure(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        let (Some(remote), home) = (self.remote.clone(), self.core.cfg.home.clone()) else { return };
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { fleet::expose(&home, &remote, mode) }).await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |p, cx| {
                p.busy = false;
                match done {
                    Ok(said) => p.exposure = Some(said),
                    Err(e) => p.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn machines_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut card = page::card(cx);
        if self.macs.is_empty() {
            card = card.child(page::note("No machines yet. Add one below.", cx));
        }
        for mac in &self.macs {
            let seen = self.seen.get(&mac.host).cloned().unwrap_or_default();
            let (dot, line) = match seen.online {
                None => (theme.muted_foreground, "Checking…".to_string()),
                Some(true) => (theme.primary, format!("Online · {} conversation(s) · {}", seen.sessions, mac.relay)),
                Some(false) => (theme.muted_foreground, format!("Not answering: {}", seen.error.clone().unwrap_or_default())),
            };
            let forget = mac.clone();
            card = card.child(
                h_flex()
                    .gap(px(10.))
                    .child(div().size(px(9.)).rounded_full().bg(dot))
                    .child(v_flex().flex_1().min_w_0().child(div().font_weight(gpui::FontWeight::MEDIUM).child(mac.name.clone())).child(page::note(line, cx)))
                    .child(page::button(SharedString::from(format!("forget-{}", mac.host)), "Forget", Look::Danger, true, cx, cx.listener(move |p, _, _, cx| p.forget(&forget, cx)))),
            );
            for request in &seen.requests {
                let id = request["id"].as_str().unwrap_or_default().to_string();
                let detail = format!(
                    "{} asks to join {} · code {}",
                    request["name"].as_str().unwrap_or("A device"),
                    mac.name,
                    request["code"].as_str().unwrap_or("-")
                );
                let (allow_mac, refuse_mac, allow_id, refuse_id) = (mac.clone(), mac.clone(), id.clone(), id.clone());
                card = card.child(
                    h_flex()
                        .pl(px(19.))
                        .gap(px(10.))
                        .child(div().flex_1().min_w_0().child(page::note(detail, cx)))
                        .child(page::button(SharedString::from(format!("refuse-{id}")), "Deny", Look::Danger, !self.busy, cx, cx.listener(move |p, _, _, cx| {
                            p.answer(refuse_mac.clone(), refuse_id.clone(), false, cx)
                        })))
                        .child(page::button(SharedString::from(format!("allow-{id}")), "Approve", Look::Primary, !self.busy, cx, cx.listener(move |p, _, _, cx| {
                            p.answer(allow_mac.clone(), allow_id.clone(), true, cx)
                        }))),
                );
            }
        }
        card.into_any_element()
    }

    fn add_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut card = page::card(cx).child(
            h_flex()
                .gap(px(10.))
                .child(div().flex_1().child(page::note("Machines on your tailnet that run BC Agents with tailnet access turned on.", cx)))
                .child(page::button("machines-search", if self.searching { "Searching…" } else { "Search Tailnet" }, Look::Plain, !self.searching, cx, cx.listener(|p, _, _, cx| p.search(cx)))),
        );
        if let Some((request, outcome)) = &self.joining {
            let line = match outcome {
                JoinOutcome::Waiting => format!(
                    "Waiting for approval. Code {}: approve it on {} (Remote Access page) or from another device it trusts, only if that screen shows the same code.",
                    request.code, request.name
                ),
                JoinOutcome::Joined(_) => format!("{} approved this computer.", request.name),
                JoinOutcome::Denied => format!("{} turned the request down.", request.name),
                JoinOutcome::Lapsed => "The request expired before anyone answered it. Ask again.".to_string(),
            };
            card = card.child(page::note(line, cx));
        }
        card = card
            .child(page::note("Or through a relay: on the other machine press Pair Device (Remote Access), then paste its pairing address here.", cx))
            .child(page::field("Pairing address", Input::new(&self.address), cx))
            .child(page::field("Name", Input::new(&self.address_name), cx))
            .child(
                h_flex()
                    .pl(px(130.))
                    .gap(px(10.))
                    .child(page::button("machines-pair", if self.pairing { "Waiting for Approval…" } else { "Pair" }, Look::Plain, !self.pairing && self.remote.is_some(), cx, cx.listener(|p, _, _, cx| p.pair_with(cx))))
                    .when(self.pairing, |row| row.child(page::note("Approve this computer on that machine under Remote Access → Needs Approval.", cx))),
            );
        match &self.peers {
            Some(peers) if peers.is_empty() => card = card.child(page::note("None found. On the other machine, turn on tailnet access below.", cx)),
            Some(peers) => {
                for peer in peers {
                    let asked = peer.clone();
                    card = card.child(
                        h_flex()
                            .gap(px(10.))
                            .child(v_flex().flex_1().min_w_0().child(peer.name.clone()).child(page::note(format!("{} · {}", peer.os, peer.url), cx)))
                            .child(page::button(SharedString::from(format!("ask-{}", peer.url)), "Ask to Join", Look::Primary, !self.busy, cx, cx.listener(move |p, _, _, cx| {
                                p.ask(asked.clone(), cx)
                            }))),
                    );
                }
            }
            None => {}
        }
        card.into_any_element()
    }

    fn this_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.exposure.as_deref().is_some_and(|e| e.contains("https://"));
        page::card(cx)
            .child(
                h_flex()
                    .gap(px(10.))
                    .child(v_flex().flex_1().min_w_0().child(div().font_weight(gpui::FontWeight::MEDIUM).child("Tailnet access to this computer")).child(page::note(
                        self.exposure.clone().unwrap_or_else(|| "Checking…".into()),
                        cx,
                    )))
                    .child(page::button(
                        "machines-expose",
                        if on { "Turn Off" } else { "Turn On" },
                        if on { Look::Plain } else { Look::Primary },
                        !self.busy && self.remote.is_some(),
                        cx,
                        cx.listener(move |p, _, _, cx| p.set_exposure(if on { "off" } else { "tailnet" }, cx)),
                    )),
            )
            .child(page::note(
                "On, other devices on your tailnet can ask to control this computer's conversations. Each request waits until you approve it here (Remote Access) or from a device you approved before.",
                cx,
            ))
            .into_any_element()
    }
}

impl Render for MachinesPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = page::frame("machines", "Machines", Some("Other computers running BC Agents, and who may control this one.".into()), cx);
        if self.remote.is_none() {
            body = body.child(page::error("bca-remote was not found in this app, ~/.bca/remote/bin or the PATH, so other machines cannot be reached."));
        }
        if let Some(e) = self.error.clone() {
            body = body.child(page::error(e));
        }
        body.child(page::section("Your Machines", cx))
            .child(self.machines_card(cx))
            .child(page::section("Continue Here", cx))
            .child(self.resume_card(cx))
            .child(page::section("Add a Machine", cx))
            .child(self.add_card(cx))
            .child(page::section("This Computer", cx))
            .child(self.this_card(cx))
    }
}
