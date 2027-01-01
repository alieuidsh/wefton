//! Single action and batch share resolution, delivery and observation.
//! Only observations may be retried. The caller holds the session lock.
use super::super::super::{SessionRecord, display::Window};
use super::*;
use serde_json::{Value, json};
use std::time::Instant;

// A crashing application may only have time to write a diagnostic.
// Pin the log before delivery and quote only the new tail on window loss.
// Toolkit warnings at startup are never treated as a failed command.
struct AppOutput(std::fs::File, u64);
impl AppOutput {
    fn open(dir: &Path) -> Option<Self> {
        use rustix::fs::{Mode, OFlags, open};
        let file = std::fs::File::from(
            open(
                dir.join("app.log"),
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?,
        );
        let meta = file.metadata().ok()?;
        meta.is_file().then_some(Self(file, meta.len()))
    }
    fn tail(&self) -> Option<String> {
        use std::os::unix::fs::FileExt;
        use wefton_foundation::redact::{held_value_registry, scrub_secrets};
        let end = self.0.metadata().ok()?.len();
        if end <= self.1 {
            return None;
        }
        let mut bytes = [0u8; 2048];
        let n = self
            .0
            .read_at(&mut bytes, self.1.max(end.saturating_sub(2048)))
            .ok()?;
        let text = String::from_utf8_lossy(&bytes[..n]);
        let line = text.lines().rev().find(|s| {
            let lower = s.to_ascii_lowercase();
            !s.trim().is_empty() && !lower.contains("warning") && !lower.contains("deprecat")
        })?;
        Some(short(&scrub_secrets(line, &held_value_registry()), 200))
    }
}

struct Observation {
    view: View,
    epoch: u64,
    frame: Frame,
}

impl Observation {
    fn feedback(&self, next: &Self) -> String {
        let window = self.frame.summary(&next.frame);
        if !next.view.registered && !next.frame.windows.is_empty() {
            return window;
        }
        if !self.view.registered {
            // Point and front-window input has no "before" tree. Only
            // report the live focused value, never a page of false arrivals.
            if window != "nothing changed"
                && let Some(focus) = next
                    .view
                    .nodes
                    .iter()
                    .find(|n| n.states.contains(&"focused"))
            {
                return format!("{window}, {}", changed_line(focus));
            }
            return window;
        }
        let delta = change(&self.view.nodes, &next.view.nodes);
        if delta == "unchanged" {
            return window;
        }
        if self.frame.windows != next.frame.windows {
            format!("{window}, {delta}")
        } else {
            delta
        }
    }

    fn missing(&self, what: &str) -> WeftonError {
        let mut lines = self
            .view
            .nodes
            .iter()
            .filter(|n| !n.id.is_empty() || n.role == "dialog" || n.role == "frame")
            .rev()
            .take(6)
            .map(|n| n.line(self.epoch))
            .collect::<Vec<_>>();
        if lines.is_empty() {
            lines.extend(
                self.frame
                    .windows
                    .iter()
                    .take(3)
                    .map(|w| format!("window {:?}", w.title)),
            );
            if lines.is_empty() {
                lines.push("no visible windows".into());
            }
        }
        lines.reverse();
        stale_ref(&format!(
            "{what}. Now: {}. Use wefton desktop tree or wefton desktop shot",
            short(&lines.join(", "), 500)
        ))
    }

    // A direct click on a collapsed menu item must pass through the
    // same popup as an explicit menu path. DoAction on the hidden item
    // can block GTK in a modal loop. Open only its own menu ancestors,
    // using live refs, starting at the deepest already visible menu.
    fn menu_path<'a>(&'a self, step: &'a Step) -> Vec<&'a str> {
        let name = match step.action.as_str() {
            "menu" | "select" if step.target.is_empty() => {
                step.value.as_deref().unwrap_or_default()
            }
            "click" | "activate" if !direct_input(step) => &step.target,
            "menu" | "select" if step.value.as_deref().is_some_and(|s| s.contains('>')) => {
                step.value.as_deref().unwrap_or_default()
            }
            _ => return Vec::new(),
        };
        if matches!(step.action.as_str(), "menu" | "select") && name.contains('>') {
            return name.split('>').take(8).collect();
        }
        let Ok(item) = self.target(name) else {
            return Vec::new();
        };
        if item.showing || !item.role.ends_with("menu item") || item.id.is_empty() {
            return Vec::new();
        }
        let mut parts = vec![item.id.as_str()];
        for parent in self
            .view
            .nodes
            .iter()
            .rev()
            .filter(|n| n.role == "menu" && !n.id.is_empty() && item.place.starts_with(&n.place))
            .take(7)
        {
            parts.push(&parent.id);
            if parent.showing {
                parts.reverse();
                return parts;
            }
        }
        Vec::new()
    }

    fn target(&self, name: &str) -> Result<&Node, WeftonError> {
        self.within(name, None)
    }

    fn within(&self, name: &str, parent: Option<&Node>) -> Result<&Node, WeftonError> {
        // Opening a menu takes a fresh walk. A sibling can now occupy
        // the old position, so locate the same parent before matching.
        let parent = parent
            .map(|p| {
                self.view
                    .nodes
                    .iter()
                    .find(|n| n.key() == p.key() && n.id == p.id)
                    .ok_or_else(|| self.missing("parent control is gone"))
            })
            .transpose()?;
        let inside = |n: &&Node| {
            parent.is_none_or(|p| {
                n.bus == p.bus
                    && n.window == p.window
                    && n.place.len() > p.place.len()
                    && n.place.starts_with(&p.place)
            })
        };
        if let Some((id, epoch)) = reference(name) {
            return self
                .view
                .nodes
                .iter()
                .filter(inside)
                .find(|n| n.id == id && epoch.is_none_or(|v| v == self.epoch))
                .ok_or_else(|| self.missing("control is gone"));
        }
        let norm = |s: &str| s.trim().trim_end_matches(['.', '…']).to_lowercase();
        let want = norm(name);
        let mut found = self
            .view
            .nodes
            .iter()
            .filter(inside)
            .filter(|n| !matches!(n.role.as_str(), "frame" | "dialog" | "window"))
            .filter(|n| {
                norm(&n.name) == want
                    || norm(&n.role) == want
                    || norm(&format!("{} {}", n.role, n.name)) == want
            });
        let hit = found
            .next()
            .ok_or_else(|| self.missing("no matching control"))?;
        // GTK4 often names the row, its grid cell and its label
        // identically. These describe one control, unlike sibling rows.
        if found.any(|other| {
            !matches!(
                hit.role.as_str(),
                "row" | "button" | "list item" | "grid cell"
            ) || !other.place.starts_with(&hit.place)
                || !matches!(other.role.as_str(), "label" | "grid cell")
                || other.name != hit.name
        }) {
            return Err(self.missing("ambiguous control, use its ref"));
        }
        Ok(hit)
    }
}

// Bound the entire delivery, including proxy setup, focus, and any
// follow-up calls. A timeout cannot tell us whether input arrived.
async fn deliver_once<T>(
    delivery: impl Future<Output = Result<T, WeftonError>>,
) -> Result<T, WeftonError> {
    with_timeout(delivery)
        .await
        .ok_or_else(|| engine_unavailable("input timed out, check the window before retrying"))?
}

struct Session<'a> {
    dir: &'a Path,
    address: &'a str,
    bus: Option<AccessibilityConnection>,
    x: Display,
    waited: Duration,
}

impl Session<'_> {
    fn picture(&mut self) -> Result<Observation, WeftonError> {
        Ok(Observation {
            frame: Frame::read(&mut self.x)?,
            view: View::default(),
            epoch: identify(self.dir, &mut [])?,
        })
    }

    async fn observe(&mut self) -> Result<Observation, WeftonError> {
        if self.bus.is_none() {
            self.bus = connect(self.address).await.ok();
        }
        let mut view = match &self.bus {
            Some(bus) => walk(bus).await?,
            None => View::default(),
        };
        let epoch = identify(self.dir, &mut view.nodes)?;
        Ok(Observation {
            view,
            epoch,
            frame: Frame::read(&mut self.x)?,
        })
    }

    async fn wait(&mut self, name: &str) -> Result<Observation, WeftonError> {
        let want = name.to_lowercase();
        let start = Instant::now();
        loop {
            let title_match = self
                .x
                .windows()?
                .iter()
                .any(|w| w.title.to_lowercase().contains(&want));
            let view = if !title_match
                && let Ok(Ok(read)) =
                    tokio::time::timeout(Duration::from_millis(600), self.observe()).await
            {
                read
            } else {
                self.picture()?
            };
            if title_match
                || view
                    .view
                    .nodes
                    .iter()
                    .any(|n| n.showing && n.name.to_lowercase().contains(&want))
            {
                self.waited += start.elapsed();
                // A mapped dialog can lead its accessibility tree by a
                // main-loop iteration. Settle it before resolving step N+1.
                return self.quiet(&view, None).await;
            }
            if start.elapsed() > Duration::from_secs(22) {
                return Err(view.missing("wait expired"));
            }
            tokio::time::sleep(Duration::from_millis(95)).await;
        }
    }

    async fn quiet(
        &mut self,
        before: &Observation,
        step: Option<&Step>,
    ) -> Result<Observation, WeftonError> {
        let direct = step.is_none_or(direct_input);
        // A file chooser can repaint the default button and then
        // validate a path asynchronously before closing.
        let accepting = step.is_some_and(|s| {
            s.action == "click"
                || s.action == "key"
                    && s.value.as_deref().is_some_and(|key| {
                        key.eq_ignore_ascii_case("return") || key.eq_ignore_ascii_case("enter")
                    })
        });
        let start = Instant::now();
        let mut timer = Quiet::new();
        let mut previous = None;

        let mut previous_view: Option<Observation> = None;
        loop {
            tokio::time::sleep(Duration::from_millis(45)).await;
            let last = previous_view.as_ref().unwrap_or(before);
            let frame = Frame::read(&mut self.x)?;
            let prev = previous.as_ref().unwrap_or(&last.frame);
            let changed = prev.different(&frame);
            let dialog = frame.windows.first().is_some_and(|w| w.transient);
            if dialog && frame.windows.first() != prev.windows.first() {
                self.x.focus(None)?;
            }
            let waiting_for_close = dialog
                && accepting
                && before.frame.windows.first() == frame.windows.first()
                && start.elapsed() < Duration::from_millis(1100);
            // A menu may unmap before its command maps a file chooser.
            // Do not return the briefly exposed owner as the result.
            let leaving_menu = accepting
                && before.frame.windows.first().is_some_and(|w| w.popup)
                && !frame
                    .windows
                    .first()
                    .is_some_and(|w| w.popup || w.transient)
                && start.elapsed() < Duration::from_millis(700);
            previous = Some(frame);
            if !timer.update(changed) || waiting_for_close || leaving_menu {
                continue;
            }
            // A modal program may stop servicing AT-SPI while continuing
            // to draw. Never let that stall an input receipt or replay an
            // input. In that case return the current picture without refs.
            let budget = Duration::from_millis(1900).saturating_sub(start.elapsed());
            let quick = direct && step.is_none_or(|s| s.action != "type" && s.action != "key");
            if dialog && quick {
                self.waited += start.elapsed();
                return self.picture();
            }
            let budget = budget.min(Duration::from_millis(if quick { 500 } else { 1100 }));
            let Ok(Ok(observed)) = tokio::time::timeout(budget, self.observe()).await else {
                self.waited += start.elapsed();
                return Ok(Observation {
                    frame: Frame::read(&mut self.x)?,
                    epoch: before.epoch,
                    view: View::default(),
                });
            };
            let stable = change(&last.view.nodes, &observed.view.nodes) == "unchanged"
                && !previous.as_ref().unwrap().different(&observed.frame);
            if direct
                || stable
                || start.elapsed() >= Duration::from_millis(1850)
                || observed.view.nodes.len() > 100
            {
                self.waited += start.elapsed();
                return Ok(observed);
            }
            timer.update(true);
            previous_view = Some(observed)
        }
    }

    async fn send(
        &mut self,
        obs: &Observation,
        step: &mut Step,
    ) -> Result<Option<Node>, WeftonError> {
        let action = step.action.as_str();
        let input = step.value.as_deref();
        let mut name = step.target.as_str();
        let mut scope = None;
        if matches!(action, "select" | "menu")
            && let Some(choice) = input
        {
            if !name.is_empty() {
                scope = Some(obs.target(name)?);
            }
            name = choice;
        }
        if action == "set"
            && let Some((x, y)) = point(name)
        {
            let Some(bus) = &self.bus else {
                return Err(obs.missing("no numeric control"));
            };
            let mut hit = None;
            for control in obs
                .view
                .nodes
                .iter()
                .filter(|n| n.numeric && n.showing)
                .take(64)
            {
                if let Ok(proxy) = AccessibleProxy::builder(bus.connection())
                    .destination(control.bus.as_str())
                    .map_err(|_| obs.missing("control gone"))?
                    .path(control.path.as_str())
                    .map_err(|_| obs.missing("control gone"))?
                    .build()
                    .await
                    && let Ok(all) = proxy.proxies().await
                    && let Ok(component) = all.component().await
                    && component
                        .contains(x.into(), y.into(), atspi::CoordType::Screen)
                        .await
                        .unwrap_or(false)
                    && hit.replace(control).is_some()
                {
                    return Err(obs.missing("multiple numeric controls"));
                }
            }
            name = &hit
                .ok_or_else(|| obs.missing("no numeric control here"))?
                .id;
        }
        if name.is_empty() && action == "set" {
            let mut controls = obs
                .view
                .nodes
                .iter()
                .filter(|n| n.numeric && n.role != "scroll bar");
            let Some(n) = controls.next() else {
                return Err(obs.missing("no numeric control"));
            };
            if controls.next().is_some() {
                return Err(obs.missing("multiple numeric controls"));
            }
            name = &n.id;
        }
        let pos = point(name).filter(|_| scope.is_none());
        if pos.is_some() || name.is_empty() || direct_input(step) {
            if action.is_empty() {
                return Err(obs.missing(crate::steps::ACTIONS));
            }
            // Tab can move focus without moving the pointer. Preserve a
            // selection at the same point only while focus still fits it.
            let mut refocus = false;
            if let Some((x, y)) = pos
                && matches!(action, "key" | "type")
                && let Some(bus) = &self.bus
                && let Some(field) = obs
                    .view
                    .nodes
                    .iter()
                    .find(|n| n.states.contains(&"focused"))
                && let Ok(proxy) = AccessibleProxy::builder(bus.connection())
                    .destination(field.bus.as_str())
                    .map_err(|_| obs.missing("control gone"))?
                    .path(field.path.as_str())
                    .map_err(|_| obs.missing("control gone"))?
                    .build()
                    .await
                && let Ok(all) = proxy.proxies().await
                && let Ok(component) = all.component().await
            {
                refocus = matches!(
                    component
                        .contains(x.into(), y.into(), atspi::CoordType::Screen)
                        .await,
                    Ok(false)
                );
            }
            self.x.input(step, pos, refocus)?;
            return Ok(None);
        }
        let mut node = obs.within(name, scope)?;
        if node.role == "label"
            && matches!(action, "select" | "click")
            && let Some(row) = obs
                .view
                .nodes
                .iter()
                .find(|n| n.role == "list item" && node.place.starts_with(&n.place))
        {
            node = row;
        }
        let gone = || obs.missing("control disappeared");
        let Some(bus) = &self.bus else {
            return Err(gone());
        };
        let proxy = AccessibleProxy::builder(bus.connection())
            .destination(node.bus.as_str())
            .map_err(|_| gone())?
            .path(node.path.as_str())
            .map_err(|_| gone())?
            .cache_properties(atspi::zbus::proxy::CacheProperties::No)
            .build()
            .await
            .map_err(|_| gone())?;
        let current = describe(&proxy).await.ok_or_else(gone)?;
        if current.role != node.role
            || current.name != node.name && (node.bounds.is_none() || current.bounds != node.bounds)
        {
            return Err(gone());
        }
        let interfaces = proxy.proxies().await.map_err(|_| gone())?;
        if matches!(action, "key" | "type" | "click") && (node.editable || action == "key") {
            if let Some(top) = obs
                .view
                .nodes
                .iter()
                .find(|n| n.bus == node.bus && n.path == node.window)
            {
                self.x.focus_title(&top.name)?;
            }
            if node.editable
                && action == "type"
                && !current.states.contains(&"focused")
                && let Ok(component) = interfaces.component().await
            {
                let _ = component.grab_focus().await;
            }
        }
        let uncertain =
            || engine_unavailable("outcome uncertain, inspect the window before retrying");
        let action = if action.is_empty() {
            if current.choices() == ["click"] {
                "click"
            } else {
                return Err(action_help(node, name, true));
            }
        } else {
            action
        };
        // A password field takes keys but never exposes its text, so
        // it is not editable. Let it fall through to focus and real
        // keys instead of refusing it as a missing control.
        let secret = node.role == "password text";
        let click = matches!(action, "click" | "select");
        if let Some(pos) = node
            .cell
            .filter(|c| click && !c.mark.is_empty())
            .and_then(|c| c.point)
        {
            let pos = cell_point(pos, &self.x.windows()?).map_err(|why| obs.missing(why))?;
            self.x.input(step, Some(pos), false)?;
        } else if (matches!(action, "type" | "replace" | "append")
            || action == "set" && !node.numeric)
            && (node.editable || (!secret && reference(name).is_some()))
        {
            if current.value != node.value {
                return Err(gone());
            }
            if !current.editable || !node.editable {
                return Err(action_help(node, name, true));
            }
            edit(&proxy, &interfaces, step, current).await?;
        } else if action == "set" && node.numeric {
            let v = input
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .ok_or_else(|| action_help(node, name, true))?;
            let value = interfaces.value().await.map_err(|_| gone())?;
            let lo = value.minimum_value().await.map_err(|_| gone())?;
            let hi = value.maximum_value().await.map_err(|_| gone())?;
            if !(lo..=hi).contains(&v) {
                return Err(obs.missing(&format!("value outside {lo}..{hi}")));
            }
            value.set_current_value(v).await.map_err(|_| uncertain())?;
        } else if action == "click" && node.editable {
            let component = interfaces.component().await.map_err(|_| gone())?;
            if !current.states.contains(&"focused")
                && !component.grab_focus().await.map_err(|_| uncertain())?
            {
                return Err(gone());
            }
        } else if action == "click"
            && current.role == "button"
            && current.showing
            && obs.frame.windows.len() == 1
            && let Ok(component) = interfaces.component().await
            // GTK4 may not implement GrabFocus. No activation has
            // been sent in that case, so its native Click is still safe.
            && component.grab_focus().await.unwrap_or(false)
        {
            // A synchronous GTK3 dialog opened inside DoAction blocks
            // that application's AT-SPI dispatcher until the dialog
            // closes. Even a standalone click can open one. Press the
            // focused button with Space outside that call. No pointer
            // and no second activation after input has been sent.
            self.x.input(
                &Step {
                    line: step.line,
                    action: "key".into(),
                    target: String::new(),
                    value: Some("space".into()),
                },
                None,
                false,
            )?;
        } else if current.role.ends_with("menu item")
            && current.showing
            && matches!(action, "click" | "menu" | "select" | "activate")
        {
            // A visible popup owns the pointer grab. Activate it through
            // that grab so gtk_dialog_run is outside AT-SPI dispatch.
            let component = interfaces.component().await.map_err(|_| gone())?;
            let (x, y, w, h) = component
                .get_extents(atspi::CoordType::Screen)
                .await
                .map_err(|_| gone())?;
            let pos = center(x, y, w, h).ok_or_else(gone)?;
            self.x.input(step, Some(pos), false)?;
        } else if let Some(index) = action_index(&current, action) {
            let actions = interfaces.action().await.map_err(|_| gone())?;
            if !actions.do_action(index).await.map_err(|_| uncertain())? {
                return Err(obs.missing("program declined its action"));
            }
        } else {
            let component = interfaces.component().await.map_err(|_| gone())?;
            if !node.showing {
                let _ = component.scroll_to(atspi::ScrollType::Anywhere).await;
            }
            if matches!(action, "select" | "click")
                && node.selectable
                && let Ok(parent) = proxy.parent().await
                && let Ok(owner) = parent.as_accessible_proxy(bus.connection()).await
                && let Ok(all) = owner.proxies().await
                && let Ok(selection) = all.selection().await
                && let Ok(index) = proxy.get_index_in_parent().await
                && index >= 0
                && owner.get_child_at_index(index).await.is_ok_and(|child| {
                    child.path_as_str() == node.path && child.name_as_str() == Some(&node.bus)
                })
            {
                if selection
                    .select_child(index)
                    .await
                    .map_err(|_| uncertain())?
                {
                    return Ok(Some(node.clone()));
                }
                return Err(obs.missing("selection declined"));
            }
            let keys = matches!(action, "key" | "type");
            if keys && component.grab_focus().await.unwrap_or(false) {
                self.x.input(step, None, false)?;
            } else {
                let (x, y, w, h) = component
                    .get_extents(atspi::CoordType::Screen)
                    .await
                    .map_err(|_| gone())?;
                let pos = center(x, y, w, h)
                    .ok_or_else(|| obs.missing("control is outside the display"))?;
                self.x.input(step, Some(pos), false)?;
            }
        }
        Ok(Some(node.clone()))
    }

    async fn step<'a>(
        &mut self,
        obs: &'a Observation,
        step: &mut Step,
    ) -> Result<(Observation, Option<String>, Option<&'a str>), WeftonError> {
        if step.action == "wait" {
            let view = self.wait(step.value.as_deref().unwrap_or_default()).await?;
            return Ok((view, None, None));
        }
        let mut parts = obs.menu_path(step);
        let buttons = step.action == "buttons";
        let mut display = None;
        if buttons {
            let missing = || obs.missing("unclear front window");
            let win = obs.frame.windows.first().ok_or_else(missing)?;
            let top = |n: &&Node| n.place.len() == 2 && n.name == win.title;
            let [front] = obs.view.nodes.iter().filter(top).collect::<Vec<_>>()[..] else {
                return Err(missing());
            };
            let here = |n: &&Node| n.bus == front.bus && n.window == front.path && n.showing;
            let visible = obs.view.nodes.iter().filter(here);
            display = visible.clone().find(|n| n.role == "text" && !n.editable);
            for name in step.value.as_deref().unwrap_or_default().split('\0') {
                let fits = |n: &&Node| n.is_button() && n.name == name;
                let hits = visible.clone().filter(fits).take(2).collect::<Vec<_>>();
                let [hit] = hits[..] else {
                    let refs = hits.iter().map(|n| &n.id).collect::<Vec<_>>();
                    return Err(obs.missing(&format!("button {name:?} matches {refs:?}")));
                };
                parts.push(&hit.id);
            }
        }
        if !parts.is_empty() {
            let mut last = None;
            let mut parent =
                if matches!(step.action.as_str(), "menu" | "select") && !step.target.is_empty() {
                    Some(obs.target(&step.target)?.clone())
                } else {
                    None
                };
            let last_part = parts.len() - 1;
            for (index, part) in parts.into_iter().enumerate() {
                let current = last.as_ref().unwrap_or(obs);
                let child = current.within(part.trim(), parent.as_ref())?;
                // Never execute a leaf command to discover whether it
                // opens a submenu. GTK exposes submenus as menu roles.
                if !buttons
                    && index != last_part
                    && !matches!(
                        child.role.as_str(),
                        "menu" | "popup menu" | "menu bar" | "menu button"
                    )
                    && !current.view.nodes.iter().any(|n| {
                        n.place.len() > child.place.len()
                            && n.place.starts_with(&child.place)
                            && n.role.contains("menu")
                    })
                {
                    return Err(current.missing("expected a submenu"));
                }
                let moved = obs.frame.windows.first() != current.frame.windows.first();
                if buttons && (moved || obs.target(part)?.key() != child.key()) {
                    return Err(current.missing("button or window changed"));
                }
                let mut item = Step {
                    target: if child.id.is_empty() {
                        part.trim().to_owned()
                    } else {
                        child.id.clone()
                    },
                    action: "click".into(),
                    value: None,
                    line: step.line,
                };
                let sent = deliver_once(self.send(current, &mut item)).await?;
                if !buttons {
                    parent = sent;
                }
                last = Some(self.quiet(current, Some(&item)).await?);
            }
            let end = last.unwrap();
            let same = |n: &&Node| display.is_some_and(|d| d.key() == n.key());
            let value = end.view.nodes.iter().find(same).map(|n| n.value.clone());
            return Ok((end, value.flatten(), None));
        }
        let node = deliver_once(self.send(obs, step)).await?;
        let after = self.quiet(obs, Some(step)).await?;
        let nodes = &after.view.nodes;
        let action = step.action.as_str();
        if !matches!(action, "type" | "set" | "append" | "replace") {
            return Ok((after, None, None));
        }
        let focused = |n: &&Node| (n.editable || n.role == "text") && n.states.contains(&"focused");
        let field = match node {
            Some(target) => nodes.iter().find(|n| n.key() == target.key()),
            None => nodes.iter().find(focused),
        };
        let value = field.and_then(|n| n.value.clone());
        if value.is_none() && !matches!(action, "type" | "append") {
            return Err(engine_unavailable("value unavailable, check window"));
        }
        let prior = field.and_then(|f| obs.view.nodes.iter().find(|n| n.key() == f.key()));
        let old = prior.and_then(|n| n.value.as_deref());
        Ok((after, value, old))
    }
}

fn cell_point((x, y): (i32, i32), windows: &[Window]) -> Result<(u16, u16), &'static str> {
    let [win] = windows else {
        return Err("cell click needs a single window");
    };
    let [l, t, _, _] = win.rect;
    center(x.saturating_add(l), y.saturating_add(t), 1, 1).ok_or("control is outside the display")
}

fn highlight_hint(point: Option<(i32, i32)>, windows: &[Window]) -> String {
    match point.and_then(|pos| cell_point(pos, windows).ok()) {
        Some((x, y)) => format!("highlight only, try button at {x},{y}"),
        None => "highlight only, inspect the picture for the button".into(),
    }
}

#[test]
fn desktop_cell_hint_uses_the_click_point_only_for_one_window() {
    let mut windows = [Window::default(), Window::default()];
    windows[0].rect = [300, 80, 640, 400];
    let p = (50, 188);
    assert_eq!(cell_point(p, &windows[..1]), Ok((350, 268)));
    assert_eq!(
        highlight_hint(Some(p), &windows[..1]),
        "highlight only, try button at 350,268"
    );
    assert_eq!(
        cell_point(p, &windows),
        Err("cell click needs a single window")
    );
    for hint in [
        highlight_hint(Some(p), &windows),
        highlight_hint(None, &windows[..1]),
        highlight_hint(Some((1000, 0)), &windows[..1]),
    ] {
        assert!(!hint.contains("button at"), "{hint}");
    }
}

fn center(x: i32, y: i32, w: i32, h: i32) -> Option<(u16, u16)> {
    point(&format!(
        "{},{}",
        x.saturating_add(w / 2),
        y.saturating_add(h / 2)
    ))
    .filter(|_| w > 0 && h > 0)
}

fn direct_input(step: &Step) -> bool {
    let window =
        step.target.starts_with("window ") && matches!(step.action.as_str(), "key" | "type");
    (window || step.target.is_empty() || point(&step.target).is_some())
        && !matches!(step.action.as_str(), "set" | "select" | "menu" | "wait")
}

pub fn perform(
    dir: &Path,
    session: &SessionRecord,
    steps: &[Step],
    batch: bool,
) -> Result<Value, WeftonError> {
    run(65, async {
        let mut desktop = Session {
            dir,
            x: Display::open(dir, session)?,
            address: &session.bus_address,
            bus: None,
            waited: Duration::ZERO,
        };
        if desktop.x.windows()?.is_empty() {
            desktop.x.wait_drawn(1600)?;
        }
        let mut initial = desktop.picture()?;
        let log = AppOutput::open(dir);
        let mut latest = None;
        let mut results = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(53);
        let mut ok = true;
        let mut output = json!({});
        for step in steps {
            if ok && Instant::now() >= deadline {
                ok = false;
                results.push(json!({"line":step.line,"status":"stopped","change":"batch time limit reached"}));
                continue;
            }
            if !ok {
                results.push(json!({"line":step.line,"status":"skipped","change":""}));
                continue;
            }
            let current = latest.as_mut().unwrap_or(&mut initial);
            let baseline = !direct_input(step)
                || step.action == "type"
                || step.action == "key" && point(&step.target).is_some();
            if baseline && step.action != "wait" && !current.view.registered {
                for _ in 0..2 {
                    match tokio::time::timeout(Duration::from_millis(1600), desktop.observe()).await
                    {
                        Ok(Ok(view)) if !view.view.nodes.is_empty() => {
                            *current = view;
                            break;
                        }
                        Ok(_) => tokio::time::sleep(Duration::from_millis(90)).await,
                        Err(_) => break,
                    }
                }
            }
            let mut step = step.clone();
            let outcome = tokio::time::timeout(
                Duration::from_secs(if step.action == "wait" { 25 } else { 20 })
                    .min(deadline.saturating_duration_since(Instant::now())),
                desktop.step(current, &mut step),
            )
            .await
            .unwrap_or_else(|_| {
                Err(engine_unavailable(
                    "step timed out, check the picture before retrying",
                ))
            });
            match outcome {
                Ok((next, value, old)) => {
                    let mut delta = current.feedback(&next);
                    // Toggle actions like multiplication may only change internal state.
                    if step.action == "click"
                        && let Ok(n) = current.target(&step.target)
                        && n.role == "toggle button"
                        && action_index(n, "click").is_some()
                    {
                        delta = format!("clicked {:?}, {delta}", n.name);
                    }
                    if let Ok(n) = next.target(&step.target) {
                        delta = match n.cell {
                            Some(Cell { mark: "", point }) => {
                                highlight_hint(point, &next.frame.windows)
                            }
                            Some(_) => changed_line(n),
                            None => delta,
                        };
                    }
                    // Clipboard shortcuts and canvas keys need not repaint.
                    let action = step.action.as_str();
                    let pointer =
                        matches!(action, "click" | "right-click" | "double-click" | "drag");
                    if delta == "nothing changed"
                        && (direct_input(&step) || pointer || action == "key")
                    {
                        delta = "nothing visible changed".into();
                    }
                    let changed = delta != "nothing changed";
                    let number = |s: &str| s.parse::<f64>().ok();
                    let expected = step.value.as_deref();
                    let typing = matches!(step.action.as_str(), "type" | "append");
                    let direct = typing && direct_input(&step);
                    let button = |n: &Node| n.states.contains(&"focused") && n.is_button();
                    let dialog = next.frame.windows.first().is_some_and(|w| w.transient);
                    let blocked = direct && dialog && next.view.nodes.iter().any(button);
                    let unknown =
                        typing && !blocked && (value.is_none() || direct && old.is_none());
                    let extra = typing
                        && expected.zip(value.as_deref()).is_some_and(|(want, got)| {
                            let mut chars = got.chars();
                            got.len() > want.len() && want.chars().all(|c| chars.any(|g| g == c))
                        });
                    let verified = value.as_deref().is_none_or(|v| {
                        step.action == "buttons"
                            || Some(v) == expected
                            || step.action == "set"
                                && number(v).is_some_and(|x| Some(x) == expected.and_then(number))
                    });
                    let observed = old.zip(value.as_deref()).zip(expected);
                    let (verified, extra) = if direct && let Some(((old, new), input)) = observed {
                        let text = input.trim_matches(char::is_control);
                        let more = new.len() != old.len() + input.len()
                            || !new.match_indices(input).any(|(i, _)| {
                                old.starts_with(&new[..i]) && old.ends_with(&new[i + input.len()..])
                            });
                        // Inserting inside an existing occurrence can split
                        // it, keeping the occurrence count unchanged.
                        let arrived = old != new
                            && (!more
                                || text.is_empty()
                                || new.matches(text).count() > old.matches(text).count());
                        (arrived, arrived && more)
                    } else {
                        (verified && !blocked, extra)
                    };
                    let completed =
                        verified && (direct || !batch || changed || step.action == "wait");
                    ok = unknown || extra || completed;
                    if unknown {
                        delta = format!("typed, not verified. {delta}");
                    } else if extra {
                        delta = format!("typed; the field changed otherwise too. {delta}");
                    } else if !verified {
                        delta = format!("failed: value mismatch. Use the field ref. {delta}")
                    }
                    if batch && let Some(actual) = &value {
                        delta = format!("value={:?} {delta}", short(actual, TEXT_LIMIT as usize));
                    }
                    if let (Some(old), Some(new)) = (old, &value)
                        && (!old.is_empty() || typing)
                    {
                        let counts = |s: &str| (s.split('\n').count(), s.chars().count());
                        let ((a, c), (b, d)) = (counts(old), counts(new));
                        delta = format!(
                            "{a} lines -> {b} lines, {c} characters -> {d} characters. {delta}"
                        );
                        if b < a && !matches!(step.action.as_str(), "replace" | "set") {
                            delta.insert_str(0, "WARNING: lines lost! Undo with key ctrl+z. ");
                        }
                    }
                    let value = value.map(|s| short(&s, TEXT_LIMIT as usize));
                    results.push(json!({"line":step.line,"status":if ok{"done"}else{"stopped"},"change":delta,"value":value}));
                    if !batch {
                        let id = reference(&step.target)
                            .map(|(id, _)| id)
                            .unwrap_or(&step.target);
                        let action = if step.action.is_empty() {
                            "click"
                        } else {
                            step.action.as_str()
                        };
                        output = json!({"ref":id,"action":action,"done":ok,"ref_epoch":next.epoch,"value":value});
                    }
                    if step.action == "buttons" {
                        let names = step.value.as_deref().unwrap_or_default();
                        let pressed = names.split('\0').collect::<Vec<_>>();
                        output["pressed"] = json!(pressed);
                        results[0]["change"] = json!(format!("pressed {pressed:?}, {delta}"));
                    }
                    latest = Some(next);
                }
                Err(e) => {
                    if !batch {
                        let mut e = e;
                        if let Ok(pixels) = desktop.x.pixels()
                            && let Ok(shot) = publish(dir, session, None, None, &pixels, None)
                            && let Some(path) = shot["path"].as_str()
                        {
                            e.message.push_str(&format!(" · {path}"));
                        }
                        if current.view.nodes.is_empty()
                            && let Some(w) = current.frame.windows.first()
                        {
                            let hint = picture_hint(&mut desktop.x, w.id);
                            e.message.push_str(&format!(" · {hint}"));
                        }
                        return Err(e);
                    }
                    ok = false;
                    results.push(
                        json!({"line":step.line,"status":"stopped","change":one_line(&e.message)}),
                    );
                    if let Ok(next) = desktop.picture() {
                        latest = Some(next)
                    }
                }
            }
        }
        let end = latest.as_ref().unwrap_or(&initial);
        output["ok"] = json!(ok);
        output["wait_ms"] = json!(desktop.waited.as_millis());
        let mut summary = initial.feedback(end);
        if batch {
            // A direct first step has no baseline tree. Include the
            // observed changes across steps even if focus has since moved.
            if !initial.view.registered {
                let changes = results
                    .iter()
                    .filter_map(|r| r["change"].as_str())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>();
                summary = short(&changes.join(", "), 500);
            }
            output["steps"] = Value::Array(results)
        } else if let Some(change) = results.first().and_then(|r| r["change"].as_str()) {
            summary = change.to_owned();
        }
        if initial
            .frame
            .windows
            .iter()
            .any(|w| !w.transient && !end.frame.windows.iter().any(|now| w.id == now.id))
            && let Some(line) = log.and_then(|p| p.tail())
        {
            summary = format!("app output {line:?}, {summary}");
        }
        output["change"] = if summary == "nothing changed" && !batch && !output["value"].is_null() {
            json!("unchanged")
        } else {
            json!(summary)
        };
        output["changed_area"] = json!(initial.frame.area(&end.frame));
        if end.view.nodes.is_empty()
            && let Some(w) = end.frame.windows.first()
        {
            output["hint"] = json!(picture_hint(&mut desktop.x, w.id));
        }
        match publish(dir, session, None, None, &end.frame.pixels, None) {
            Ok(shot) => output["path"] = shot["path"].clone(),
            Err(e) => output["picture_error"] = json!(e.message),
        }
        Ok(output)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_input_stops_before_step_deadline_without_replay() {
        let mut sends = 0;
        let result = run(
            6,
            deliver_once(async {
                sends += 1;
                std::future::pending::<Result<(), WeftonError>>().await
            }),
        );
        assert_eq!(sends, 1);
        assert!(result.unwrap_err().message.contains("input timed out"));
    }
}
