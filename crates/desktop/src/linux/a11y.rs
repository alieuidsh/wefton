//! AT-SPI tree walk over the private session bus (D1).

use super::{
    SessionRecord, TREE_CAP_BYTES, atomic_write, dbus_unescape, invalid_bilingual, io_error,
    session::random_bytes, tree_dir,
};

mod inner {
    use super::super::{
        display::{Display, Window},
        feedback::{Frame, Quiet},
        lifecycle::publish,
    };
    use super::{TREE_CAP_BYTES, invalid_bilingual, io_error, tree_dir};
    use crate::messages::{engine_unavailable, stale_ref};
    use crate::steps::{Step, point, reference};
    use atspi::connection::AccessibilityConnection;
    use atspi::proxy::accessible::{AccessibleProxy, ObjectRefExt};
    use atspi::proxy::bus::BusProxy;
    use atspi::proxy::device_event_controller::{DeviceEventControllerProxy, KeySynthType};
    use atspi::proxy::proxy_ext::{Proxies, ProxyExt};
    use atspi::zbus::Address;
    use atspi::zbus::connection::Builder;
    use atspi::{AtspiError, RelationType, State};
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use wefton_foundation::core_error::WeftonError;

    const MAX_DEPTH: usize = 24;
    const MAX_NODES: usize = 2000;
    const CALL_TIMEOUT_MS: u64 = 4000;
    const MAX_REFS_BYTES: usize = 4 * 1024 * 1024;

    const TEXT_LIMIT: i32 = 1024;
    const DRAWN_HINT: &str = "Drawn area: use the picture. Click X,Y then type, double-click X,Y to open, or drag X,Y to X,Y / 自繪區域：按圖點擊後輸入、雙擊開啟或拖曳";
    pub(crate) const EMPTY_HINT: &str =
        "No AT-SPI refs. wefton desktop shot · wefton desktop act 40,60 click / 可按圖點擊";

    fn picture_hint(x: &mut Display, id: u32) -> &'static str {
        if !x.first_hint(id).unwrap_or(false) {
            return EMPTY_HINT;
        }
        concat!(
            "Use the picture. No AT-SPI ref needed. Type in the focused field ",
            "(replace the sample text): wefton desktop act type 'echo hello'",
            " then confirm with wefton desktop act key Return. ",
            "To click, use full-size coordinates, e.g. wefton desktop act 40,60 click. ",
            "Refresh with wefton desktop shot / 可直接在焦點欄位輸入，按 Return 確認，或依原圖座標點擊。",
        )
    }

    #[derive(Debug, Clone, Default)]
    struct Node {
        id: String,
        role: String,
        name: String,
        bus: String,
        path: String,
        value: Option<String>,
        states: Vec<&'static str>,
        actions: Vec<String>,
        bounds: Option<(i32, i32, i32, i32)>,
        editable: bool,
        window: String,
        place: Vec<usize>,
        selectable: bool,
        showing: bool,
        enabled: bool,
        sensitive: bool,
        numeric: bool,
        row: Option<i32>,
        cell: Option<Cell>,
    }

    #[derive(Debug, Clone, Copy)]
    struct Cell {
        mark: &'static str,
        point: Option<(i32, i32)>,
    }

    fn short(s: &str, limit: usize) -> String {
        if let Some((end, _)) = s.char_indices().nth(limit) {
            format!("{}…", &s[..end])
        } else {
            s.to_owned()
        }
    }

    fn one_line(text: &str) -> String {
        text.replace(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'], " ")
    }

    impl Node {
        fn is_button(&self) -> bool {
            self.role != "spin button" && self.role.ends_with("button")
        }

        fn with_cell(mut self, mark: &'static str, bounds: Option<(i32, i32, i32, i32)>) -> Self {
            let point = bounds.and_then(|(x, y, w, h)| {
                if w <= 0 || h <= 0 {
                    return None;
                }
                // Zenity 4 omits the shadow and dialog padding from GTK4 coordinates.
                let zen = i32::from(self.path.starts_with("/org/gnome/Zenity/"));
                Some((
                    x.checked_add(w / 2 + 36 * zen)?,
                    y.checked_add(h / 2 + 44 * zen)?,
                ))
            });
            self.cell = Some(Cell { mark, point });
            self
        }

        fn inherit_cell(&mut self, source: &Node) {
            // A row can contain multiple controls. Never redirect a toggle
            // to a sibling, even when only the sibling reports a point.
            if self.cell.is_none_or(|cell| cell.mark.is_empty()) {
                self.cell = source.cell;
            }
        }

        fn description(&self) -> String {
            let mut text = format!(
                "{}{}",
                one_line(&self.role),
                self.cell.map_or("", |c| c.mark)
            );
            if !self.name.is_empty() {
                text.push_str(&format!(" {:?}", short(&self.name, 160)));
            }
            if let Some(value) = &self.value
                && (self.editable || value != &self.name)
            {
                text.push_str(&format!(" value={:?}", short(value, 160)));
            }
            for state in &self.states {
                text.push(' ');
                text.push_str(state);
            }
            text
        }

        fn choices(&self) -> Vec<&str> {
            let mut names: Vec<_> = self
                .actions
                .iter()
                .map(String::as_str)
                .filter(|a| !a.is_empty())
                .collect();
            if self.editable {
                names.push("type");
            }
            if self.numeric {
                names.push("set");
            }
            if self.selectable {
                names.push("select");
            }
            if self.role == "calendar" {
                names.push("key");
            }
            names
        }

        /// Only controls take numbers. Passive labels stay in reading order.
        fn line(&self, epoch: u64) -> String {
            if self.id.is_empty() {
                return self.description();
            }
            let choices = self.choices();
            let mut line = format!("{}@{epoch} {}", self.id, self.description());
            if !choices.is_empty() {
                line.push_str(&format!(" [{}]", choices.join(", ")));
            }
            line
        }

        fn key(&self) -> (&str, &str) {
            (&self.bus, &self.path)
        }
    }

    async fn with_timeout<T, F>(future: F) -> Option<T>
    where
        F: std::future::Future<Output = T>,
    {
        tokio::time::timeout(std::time::Duration::from_millis(CALL_TIMEOUT_MS), future)
            .await
            .ok()
    }

    /// The daemon prints spec-escaped addresses (`%20` for spaces) while the
    /// socket lives at the raw path; this client library takes `unix:path=`
    /// verbatim, so try the printed form first and the unescaped path on
    /// failure. The as-is-first order keeps raw paths containing a literal
    /// `%` working.
    fn address_candidates(text: &str) -> Vec<String> {
        let mut out = vec![text.to_owned()];
        if text.contains('%')
            && let Some(rest) = text.strip_prefix("unix:path=")
        {
            let mut parts = rest.splitn(2, ',');
            let path = parts.next().unwrap_or_default();
            let unescaped = super::dbus_unescape(path);
            if unescaped != path {
                let mut rebuilt = String::from("unix:path=");
                rebuilt.push_str(&unescaped);
                if let Some(tail) = parts.next() {
                    rebuilt.push(',');
                    rebuilt.push_str(tail);
                }
                out.push(rebuilt);
            }
        }
        out
    }

    /// Connect to the private session bus, ask it for the AT-SPI bus address
    /// (activating `at-spi-bus-launcher` on demand), and open the a11y side.
    pub async fn connect(session_bus: &str) -> Result<AccessibilityConnection, String> {
        let mut last = String::from("no bus address");
        for candidate in address_candidates(session_bus) {
            let session_addr: Address = match candidate.parse() {
                Ok(addr) => addr,
                Err(e) => {
                    last = format!("bad session bus address: {e}");
                    continue;
                }
            };
            let builder = match Builder::address(session_addr) {
                Ok(builder) => builder,
                Err(e) => {
                    last = format!("bad session bus: {e}");
                    continue;
                }
            };
            match builder.build().await {
                Ok(session) => return connect_a11y(&session).await,
                Err(e) => last = format!("cannot reach session bus: {e}"),
            }
        }
        Err(last)
    }

    async fn connect_a11y(
        session: &atspi::zbus::Connection,
    ) -> Result<AccessibilityConnection, String> {
        let proxy = BusProxy::new(session)
            .await
            .map_err(|e| format!("no a11y bus proxy: {e}"))?;
        let addr_text: String = with_timeout(proxy.get_address())
            .await
            .ok_or_else(|| "a11y bus activation timed out".to_owned())?
            .map_err(|e| format!("a11y bus unavailable: {e}"))?;
        if addr_text.trim().is_empty() {
            return Err("a11y bus address is empty".to_owned());
        }
        let mut last = String::new();
        for candidate in address_candidates(addr_text.trim()) {
            let addr: Address = match candidate.parse() {
                Ok(addr) => addr,
                Err(e) => {
                    last = format!("bad a11y bus address: {e}");
                    continue;
                }
            };
            match AccessibilityConnection::from_address(addr).await {
                Ok(connection) => return Ok(connection),
                Err(e) => last = format!("cannot open a11y bus: {e}"),
            }
        }
        Err(last)
    }

    async fn read_text(interfaces: &Proxies<'_>) -> Option<String> {
        let text = interfaces.text().await.ok()?;
        let count = text.character_count().await.ok()?;
        (0..=65536).contains(&count).then_some(())?;
        text.get_text(0, count).await.ok()
    }

    async fn describe(proxy: &AccessibleProxy<'_>) -> Option<Node> {
        let role = short(&proxy.get_role_name().await.ok()?.to_lowercase(), 48);
        let states = proxy.get_state().await.ok()?;
        // A hidden GTK toolbar may still expose every child as Visible.
        // Do not advertise these duplicates of the live menu commands.
        if role == "tool bar" && !states.contains(State::Showing) {
            return Some(Node {
                role,
                ..Node::default()
            });
        }
        if role == "application"
            || states.contains(State::Defunct)
            // A hidden GTK formula entry can be Visible and accept writes.
            || (states.contains(State::Editable) && !states.contains(State::Showing))
            || (!states.contains(State::Visible)
                && !states.contains(State::Showing)
                && !role.contains("menu"))
        {
            return None;
        }
        let interfaces = proxy.proxies().await.ok()?;
        let private = role == "password text";
        let editable =
            !private && states.contains(State::Editable) && !states.contains(State::ReadOnly);
        let labelled = |r: &&(RelationType, _)| r.0 == RelationType::LabelledBy;
        let mut name = proxy.name().await.unwrap_or_default();
        if name.is_empty()
            && (editable || interfaces.value().await.is_ok())
            && let Ok(relations) = proxy.get_relation_set().await
            && let Some((_, labels)) = relations.iter().take(32).find(labelled)
            && let Some(label) = labels.first()
            && let Ok(label) = label.as_accessible_proxy(proxy.inner().connection()).await
        {
            name = label.name().await.unwrap_or_default();
        }
        let mut value = if private || (role == "label" && !name.is_empty()) {
            None
        } else {
            read_text(&interfaces).await
        };
        let editable = editable && value.is_some();
        let mut numeric = false;
        if !private
            && let Ok(number) = interfaces.value().await
            && let Ok(current) = number.current_value().await
        {
            numeric = true;
            value = value.filter(|_| editable).or(Some(current.to_string()));
        }
        let mut actions = Vec::new();
        if let Ok(action) = interfaces.action().await {
            let count = action.n_actions().await.unwrap_or_default();
            for index in 0..count.min(32) {
                let name = action.get_name(index).await.unwrap_or_default();
                // These strings also appear in runnable examples.
                let safe = name.len() <= 48
                    && !name.starts_with('-')
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || " -_".contains(c));
                actions.push(if safe { name } else { String::new() });
            }
        }
        let showing = states.contains(State::Showing);
        let enabled = states.contains(State::Enabled);
        let sensitive = states.contains(State::Sensitive);
        let selectable = states.contains(State::Selectable)
            || matches!(
                role.as_str(),
                "icon"
                    | "page tab"
                    | "list item"
                    | "table cell"
                    | "tree item"
                    | "list box"
                    | "combo box"
            );
        let states = [
            State::SingleLine,
            State::MultiLine,
            State::Focused,
            State::Checked,
            State::Pressed,
            State::Expanded,
            State::Selected,
        ]
        .into_iter()
        .filter(|state| states.contains(*state))
        .map(|s| s.to_static_str())
        .collect();
        let table = interfaces.table_cell().await.ok();
        let mut bounds = None;
        if showing
            && (role == "label" || name.is_empty() && (editable || numeric && role != "scroll bar"))
            && let Ok(area) = interfaces.component().await
        {
            bounds = area.get_extents(atspi::CoordType::Screen).await.ok();
        }
        if editable
            && name.is_empty()
            && let Ok(mut attrs) = proxy.get_attributes().await
        {
            name = attrs.remove("placeholder-text").unwrap_or_default();
        }
        let node = Node {
            bounds,
            row: async { Some(table?.position().await.ok()?.0) }.await,
            role,
            name: short(name.trim(), TEXT_LIMIT as usize),
            value,
            actions,
            editable,
            states,
            bus: proxy.inner().destination().to_string(),
            path: proxy.inner().path().to_string(),
            numeric,
            showing,
            enabled,
            sensitive,
            selectable,
            ..Node::default()
        };
        let checked = usize::from(node.states.contains(&"checked"));
        let tick = Some([" [ ]", " [x]"][checked]);
        let mark = match node.role.as_str() {
            "radio" => Some([" ( )", " (•)"][checked]),
            "checkbox" => tick,
            "grid cell" if node.name.is_empty() => Some(""),
            "table cell" if action_index(&node, "toggle").is_some() => tick,
            _ => None,
        };
        if let Some(mark) = mark.filter(|_| node.name.is_empty() || node.row.is_some()) {
            let bounds = match interfaces.component().await {
                Ok(area) => area.get_extents(atspi::CoordType::Window).await.ok(),
                Err(_) => None,
            };
            return Some(node.with_cell(mark, bounds));
        }
        if node.choices().is_empty()
            && !matches!(
                node.role.as_str(),
                "panel" | "icon" | "drawing area" | "layered pane"
            )
            && node.name.is_empty()
            && node.value.as_deref().is_none_or(str::is_empty)
        {
            return None;
        }
        Some(node)
    }

    #[derive(Default)]
    struct View {
        registered: bool,
        nodes: Vec<Node>,
    }

    mod bulk;
    /// Count visited objects (including containers), not just the lines shown.
    async fn walk(connection: &AccessibilityConnection) -> Result<View, WeftonError> {
        let root = connection
            .root_accessible_on_registry()
            .await
            .map_err(|_| engine_unavailable("AT-SPI registry unavailable"))?;
        let apps = with_timeout(root.get_children())
            .await
            .and_then(Result::ok)
            .ok_or_else(|| engine_unavailable("cannot read AT-SPI registry"))?;
        let mut view = View {
            registered: !apps.is_empty(),
            nodes: Vec::new(),
        };
        // Pipeline independent siblings, then restore reading order. A
        // scrolled-out control is still available via its native action.
        let mut pending: std::collections::VecDeque<_> = apps
            .into_iter()
            .take(MAX_NODES)
            .enumerate()
            .map(|(i, o)| (o, vec![i], String::new()))
            .collect();
        let mut jobs = tokio::task::JoinSet::new();
        let mut seen = pending.len();
        let mut bulk = bulk::Bulk::default();
        loop {
            while jobs.len() < 24 {
                let Some((object, place, window)) = pending.pop_front() else {
                    break;
                };
                if object.is_null() {
                    continue;
                }
                if let Some((mut node, children)) = bulk.take(&object) {
                    if let Some(n) = &mut node {
                        n.window = window.clone();
                        n.place = place.clone();
                    }
                    jobs.spawn(async move { Some((place, window, node, children)) });
                    continue;
                }
                let bus = connection.connection().clone();
                jobs.spawn(async move {
                    with_timeout(async {
                        let proxy = object.as_accessible_proxy(&bus).await.ok()?;
                        let window = if place.len() == 2 {
                            object.path_as_str().to_owned()
                        } else {
                            window
                        };
                        let mut node = if place.len() == 1 {
                            None
                        } else {
                            describe(&proxy).await
                        };
                        if node
                            .as_ref()
                            .is_some_and(|n| n.role == "tool bar" && !n.showing)
                        {
                            return None;
                        }
                        let hidden = node.as_ref().is_some_and(|n| {
                            n.role == "page tab" && !n.states.contains(&"selected")
                        });
                        let children = if hidden || place.len() >= MAX_DEPTH {
                            vec![]
                        } else {
                            proxy.get_children().await.unwrap_or_default()
                        };
                        // Some icon views expose only a leaf panel. Do
                        // not guess its contents from the filesystem.
                        if let Some(n) = &mut node
                            && matches!(n.role.as_str(), "panel" | "drawing area" | "layered pane")
                            && n.name.is_empty()
                            && n.choices().is_empty()
                        {
                            if children.is_empty()
                                && n.showing
                                && let Ok(all) = proxy.proxies().await
                                && let Ok(area) = all.component().await
                                && let Ok((x, y, w, h)) =
                                    area.get_extents(atspi::CoordType::Screen).await
                                && w >= 32
                                && h >= 32
                            {
                                n.role = "drawn area".into();
                                n.name = format!("{x},{y},{w},{h}");
                            } else {
                                node = None;
                            }
                        }
                        if let Some(n) = &mut node {
                            n.window = window.clone();
                            n.place = place.clone();
                        }
                        Some((place, window, node, children))
                    })
                    .await
                    .flatten()
                });
            }
            let Some(result) = jobs.join_next().await else {
                break;
            };
            let Ok(Some((place, window, node, children))) = result else {
                continue;
            };
            if let Some(node) = node {
                view.nodes.push(node)
            }
            if place.len() >= MAX_DEPTH {
                continue;
            }
            bulk.load(connection.connection(), &children).await;
            for (i, child) in children.into_iter().take(MAX_NODES - seen).enumerate() {
                let mut next = place.clone();
                next.push(i);
                pending.push_back((child, next, window.clone()));
                seen += 1;
            }
        }
        view.nodes.sort_by(|a, b| a.place.cmp(&b.place));
        let visible = view.nodes.iter().filter(|n| n.bounds.is_some());
        let labels: Vec<_> = visible.filter(|n| n.role == "label").cloned().collect();
        for n in view.nodes.iter_mut().filter(|n| n.role != "label") {
            let Some((x, y, w, h)) = n.bounds else {
                continue;
            };
            let score = |l: &Node| {
                let (a, b, c, d) = l.bounds?;
                if n.bus != l.bus || n.window != l.window {
                    return None;
                }
                let (r, t) = (a.checked_add(c)?, b.checked_add(d)?);
                let left = r <= x && b < y.checked_add(h)? && t > y;
                let above = t <= y && a < x.checked_add(w)? && r > x;
                let gap = if left { x.abs_diff(r) } else { y.abs_diff(t) };
                (left || above).then(|| (gap, l.name.clone()))
            };
            if let Some((_, label)) = labels.iter().filter_map(score).min() {
                n.name = label;
            }
        }
        // Without a point only the toggle itself can invoke its action.
        let cells = view
            .nodes
            .iter()
            .filter(|c| c.cell.is_some_and(|cell| cell.point.is_some()));
        for c in cells.cloned().collect::<Vec<_>>() {
            let parent = &c.place[..c.place.len() - 1];
            for n in &mut view.nodes {
                let same = c.row.is_some() && c.row == n.row && n.place.starts_with(parent);
                if same || n.role == "row" && parent.starts_with(&n.place) {
                    n.inherit_cell(&c);
                }
            }
        }
        Ok(view)
    }

    fn runtime() -> Result<tokio::runtime::Runtime, WeftonError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .map_err(|e| io_error(format!("cannot start async runtime: {e}")))
    }

    pub fn refs_path(desktop: &Path) -> PathBuf {
        tree_dir(desktop).join("refs.json")
    }

    pub fn forget_refs(desktop: &Path) -> Result<(), WeftonError> {
        let path = refs_path(desktop);
        if wefton_foundation::fs_probe::path_is_absent(&path) {
            return Ok(());
        }
        let old = read_refs(&path)?;
        let next = old["next"]
            .as_u64()
            .ok_or_else(|| io_error("invalid desktop reference counter".into()))?;
        super::atomic_write(&path, &new_refs(next)?.to_string())
            .map_err(|e| io_error(e.to_string()))
    }

    fn new_refs(next: u64) -> Result<serde_json::Value, WeftonError> {
        let epoch = (u64::from_le_bytes(super::random_bytes()?) >> 12) + 1;
        Ok(serde_json::json!({"epoch":epoch,"next":next,"refs":[]}))
    }

    fn read_refs(path: &Path) -> Result<serde_json::Value, WeftonError> {
        let data =
            wefton_foundation::fs_probe::read_regular_file_bounded(path, MAX_REFS_BYTES as u64)
                .map_err(|e| io_error(format!("cannot read desktop identities: {e:?}")))?;
        serde_json::from_slice(&data).map_err(|e| io_error(e.to_string()))
    }

    // The epoch names the life of this private bus. A monotonically
    // increasing suffix cannot be reassigned after a control disappears.
    // Keep identity only, never old text contents, actions or state.
    fn identify(desktop: &Path, nodes: &mut [Node]) -> Result<u64, WeftonError> {
        let path = refs_path(desktop);
        let fresh = wefton_foundation::fs_probe::path_is_absent(&path);
        let saved = if fresh {
            new_refs(1)?
        } else {
            read_refs(&path)?
        };
        let invalid = || io_error("invalid desktop identities".into());
        let epoch = saved["epoch"].as_u64().ok_or_else(invalid)?;
        let mut next = saved["next"].as_u64().ok_or_else(invalid)?;
        let records = saved["refs"]
            .as_array()
            .filter(|r| r.len() <= MAX_NODES)
            .ok_or_else(invalid)?;
        let mut by_path = std::collections::HashMap::new();
        let mut by_place = std::collections::HashMap::new();
        for old in records {
            let bus = old["bus"].as_str().ok_or_else(invalid)?;
            let path = old["path"].as_str().ok_or_else(invalid)?;
            let window = old["window"].as_str().ok_or_else(invalid)?;
            let place = old["place"].as_str().ok_or_else(invalid)?;
            by_path.insert((bus, path), old);
            if !place.is_empty() {
                by_place.insert((bus, window, place), old);
            }
        }
        let addresses: std::collections::HashSet<_> = nodes
            .iter()
            .map(|n| (n.bus.clone(), n.path.clone()))
            .collect();
        let mut refs = Vec::new();
        for node in nodes.iter_mut().filter(|n| !n.choices().is_empty()) {
            let place = format!("{:?}", node.place.get(2..).unwrap_or_default());
            let bus = node.bus.as_str();
            let same = |v: &&serde_json::Value| {
                v["role"] == node.role && v["name"] == node.name && v["window"] == node.window
            };
            let old = by_path.get(&node.key()).copied().filter(same).or_else(|| {
                by_place
                    .get(&(bus, node.window.as_str(), place.as_str()))
                    .copied()
                    .filter(same)
                    .filter(|v| {
                        !addresses.contains(&(
                            node.bus.clone(),
                            v["path"].as_str().unwrap_or_default().to_owned(),
                        ))
                    })
            });
            if let Some(id) = old.and_then(|o| o["id"].as_str()) {
                node.id = id.to_owned();
            } else {
                node.id = format!("e{next}");
                next = next.checked_add(1).ok_or_else(invalid)?;
            }
            refs.push(serde_json::json!({"id":node.id,"bus":node.bus,"path":node.path,"window":node.window,
                "role":node.role,"name":node.name,"place":place}));
        }
        // A tab switch can hide a still live subtree. Retain only its
        // address identity while the window exists. Never resolve an
        // absent control or transfer its number by location when hidden.
        let live: std::collections::HashSet<_> = nodes
            .iter()
            .map(|n| (n.bus.as_str(), n.window.as_str()))
            .collect();
        let used: std::collections::HashSet<_> = nodes.iter().map(|n| n.id.as_str()).collect();
        for old in records {
            if refs.len() == MAX_NODES {
                break;
            }
            let key = (
                old["bus"].as_str().ok_or_else(invalid)?,
                old["window"].as_str().ok_or_else(invalid)?,
            );
            if live.contains(&key)
                && !used.contains(old["id"].as_str().ok_or_else(invalid)?)
                && !addresses.contains(&(
                    key.0.to_owned(),
                    old["path"].as_str().ok_or_else(invalid)?.to_owned(),
                ))
            {
                let mut dormant = old.clone();
                dormant["place"] = "".into();
                refs.push(dormant);
            }
        }
        // A transient empty registry must not expire every identity.
        // Action resolution only ever consults nodes in a fresh walk.
        if nodes.is_empty() && !fresh {
            return Ok(epoch);
        }
        let value = serde_json::json!({"epoch":epoch,"next":next,"refs":refs});
        if fresh || saved != value {
            let text = value.to_string();
            if text.len() > MAX_REFS_BYTES {
                return Err(invalid());
            }
            std::fs::create_dir_all(tree_dir(desktop)).map_err(|e| io_error(e.to_string()))?;
            super::atomic_write(&path, &text).map_err(|e| io_error(e.to_string()))?;
        }
        Ok(epoch)
    }

    const KEEP_TREES: usize = 32;

    // Called under the desktop operation lock. Only our own scratch files
    // and snapshots can expire, never refs.json or arbitrary .txt files.
    fn publish_tree(dir: &Path, id: u64, mut text: impl std::io::Read) -> std::io::Result<PathBuf> {
        use rustix::fs::{Mode, OFlags, open};
        use std::os::fd::AsRawFd;
        std::fs::create_dir_all(dir)?;
        // Keep publication and expiry on the directory we enumerated.
        let folder = open(
            dir,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let held = PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd()));
        let name = format!("tree-{id:016x}.txt");
        let mut old = Vec::new();
        for (index, entry) in std::fs::read_dir(&held)?.take(4097).enumerate() {
            if index == 4096 {
                return Err(std::io::Error::other("too many desktop tree files"));
            }
            let entry = entry?;
            if entry.file_name() == name.as_str() {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(suffix) = name.strip_prefix(".tree-pending-")
                && suffix.len() == 16
                && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
                && entry.file_type()?.is_file()
            {
                std::fs::remove_file(entry.path())?;
            } else if let Some(number) = name
                .strip_prefix("tree-")
                .and_then(|s| s.strip_suffix(".txt"))
                && number.len() == 16
                && number.bytes().all(|b| b.is_ascii_hexdigit())
                && entry.file_type()?.is_file()
            {
                old.push((entry.metadata()?.modified()?, entry.path()));
            }
        }
        let mut pending = tempfile::Builder::new()
            .prefix(".tree-pending-")
            .rand_bytes(16)
            .tempfile_in(&held)?;
        std::io::copy(&mut text, &mut pending)?;
        pending.as_file().sync_all()?;
        old.sort_unstable();
        for (_, expired) in old.iter().rev().skip(KEEP_TREES - 1) {
            std::fs::remove_file(expired)?;
        }
        pending
            .persist_noclobber(held.join(&name))
            .map_err(|e| e.error)?;
        Ok(dir.join(name))
    }

    fn capped_items(
        desktop: &Path,
        epoch: u64,
        nodes: &[Node],
    ) -> Result<(Vec<String>, bool, String), WeftonError> {
        let mut ordered: Vec<_> = nodes.iter().collect();
        // Long menus can exhaust both the CLI preview and the 8 KiB
        // budget before a single document, field or file is visible.
        ordered.sort_by_key(|n| match n.role.as_str() {
            "frame" | "dialog" | "file chooser" => 0,
            "drawn area" | "icon" => 1,
            _ if n.showing && n.role.ends_with("menu item") => 1,
            _ if n.editable || n.states.contains(&"focused") => 2,
            _ if n.role.contains("menu") || n.role == "separator" => 4,
            _ => 3,
        });
        let lines: Vec<String> = ordered.iter().map(|node| node.line(epoch)).collect();
        let joined = lines.join("\n");
        let full_path = publish_tree(
            &tree_dir(desktop),
            u64::from_le_bytes(super::random_bytes()?),
            joined.as_bytes(),
        )
        .map_err(|e| io_error(e.to_string()))?;
        if joined.len() <= TREE_CAP_BYTES {
            return Ok((lines, false, full_path.display().to_string()));
        }
        // The 8 KiB reply cap holds unconditionally: beyond it the caller
        // reads the overflow file.
        let mut kept = Vec::new();
        let mut bytes = 0usize;
        for line in &lines {
            if bytes + line.len() + 1 > TREE_CAP_BYTES {
                break;
            }
            bytes += line.len() + 1;
            kept.push(line.clone());
        }
        Ok((kept, true, full_path.display().to_string()))
    }

    /// Limit the whole operation while holding the desktop lock, including
    /// inactive clients with many nodes and the initial bus connection.
    fn run<T>(
        seconds: u64,
        operation: impl Future<Output = Result<T, WeftonError>>,
    ) -> Result<T, WeftonError> {
        runtime()?.block_on(async {
            tokio::time::timeout(Duration::from_secs(seconds), operation)
                .await
                .map_err(|_| crate::messages::engine_unavailable("desktop operation timed out"))?
        })
    }

    fn capture(
        desktop: &Path,
        session: &super::SessionRecord,
        starting: bool,
    ) -> Result<(serde_json::Value, Vec<Node>), WeftonError> {
        let view = run(if starting { 6 } else { 3 }, async {
            // Reconnect once on a failed bus call. A newly mapped
            // application can also register after the first empty walk.
            let read = || async {
                let connection = connect(&session.bus_address)
                    .await
                    .map_err(|detail| engine_unavailable(&format!("a11y bus: {detail}")))?;
                let mut view = walk(&connection).await?;
                for _ in 0..if starting { 16 } else { 10 } {
                    if !view.nodes.is_empty() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    view = walk(&connection).await?;
                }
                Ok(view)
            };
            // A modal client can hang the first walk. Reserve half of the
            // overall budget for a fresh connection, even on timeout.
            let first = Duration::from_millis(if starting { 3000 } else { 1500 });
            match tokio::time::timeout(first, read()).await {
                Ok(Ok(view)) => Ok(view),
                _ => read().await,
            }
        })
        .or_else(|e| {
            if Display::open(desktop, session)?.windows()?.is_empty() {
                Err(e)
            } else {
                Ok(View::default())
            }
        })?;
        finish_capture(desktop, session, starting, view)
    }

    // Window titles are only a hint, never an identity for input.
    // A second application may have a window but no AT-SPI bridge.
    fn window_hint(windows: &[Window], nodes: &[Node], hint: Option<&str>) -> Option<String> {
        let mut titles: Vec<_> = nodes
            .iter()
            .filter(|n| n.place.len() == 2)
            .map(|n| n.name.as_str())
            .collect();
        if !nodes.is_empty()
            && windows.iter().filter(|w| !w.popup).any(|w| {
                if let Some(index) = titles.iter().position(|title| *title == w.title) {
                    titles.swap_remove(index);
                    false
                } else {
                    true
                }
            })
        {
            let tip = "If a window has no refs, use wefton desktop shot and click by coordinates / 若視窗沒有參照，請依截圖座標點擊";
            return Some(hint.map_or_else(|| tip.to_owned(), |h| format!("{h} · {tip}")));
        }
        hint.map(str::to_owned)
    }

    fn finish_capture(
        desktop: &Path,
        session: &super::SessionRecord,
        starting: bool,
        View {
            registered,
            mut nodes,
        }: View,
    ) -> Result<(serde_json::Value, Vec<Node>), WeftonError> {
        let epoch = identify(desktop, &mut nodes)?;
        let (items, truncated, full_path) = capped_items(desktop, epoch, &nodes)?;
        let est_tokens = wefton_foundation::token_estimate::est_tokens(&items.join("\n"));
        let short_button = |n: &&Node| n.showing && n.is_button() && n.name.chars().count() == 1;
        let mut reply = serde_json::json!({
            "ok": true,
            "ref_epoch": epoch,
            "display": session.display,
            "items": items,
            "windows": [],
            "hint": null,
            "truncated": truncated,
            "full_path": full_path,
            "est_tokens": est_tokens,
        });
        // X can disappear between the completed AT-SPI walk and any
        // part of the picture, including the initial window query.
        let screen = Display::open(desktop, session).and_then(|mut x| {
            let mut windows = x.windows()?;
            if !starting && windows.is_empty() {
                x.wait_drawn(900)?;
                windows = x.windows()?;
            }
            Ok((x, windows))
        });
        let (mut x, windows) = match screen {
            Ok(pair) => pair,
            Err(error) if !nodes.is_empty() => {
                if !starting {
                    reply["picture_error"] = error.message.into();
                }
                return Ok((reply, nodes));
            }
            Err(error) => return Err(error),
        };
        let surfaces: Vec<_> = windows
            .iter()
            .take(8)
            .map(|w| {
                let [l, t, width, height] = w.rect;
                let kind = match (w.popup, w.transient) {
                    (true, _) => "popup",
                    (_, true) => "dialog",
                    _ => "window",
                };
                let title = short(&w.title, 96);
                format!("{kind} {title:?} at {l},{t} {width}x{height}")
            })
            .collect();
        let hint = if !registered || nodes.is_empty() {
            Some(match windows.first() {
                Some(w) => picture_hint(&mut x, w.id),
                None if starting => EMPTY_HINT,
                None => {
                    "No window is open. Run wefton desktop start --app <command> / 尚未開啟視窗"
                }
            })
        } else if nodes.iter().any(|n| n.role == "file chooser" && n.showing) {
            Some("Enter a path in Name or use key ctrl+l, type the full path, then key Return.")
        } else if starting && nodes.iter().filter(short_button).count() >= 6 {
            Some(r#"wefton desktop act press "12+3=" or act press "4" "sqrt" "=" / 依名稱按下按鈕"#)
        } else if nodes.iter().any(|n| n.role == "drawn area") {
            Some(DRAWN_HINT)
        } else {
            None
        };
        reply["windows"] = surfaces.into();
        reply["hint"] = window_hint(&windows, &nodes, hint).into();
        if !starting {
            let pixels = x.pixels();
            match pixels.and_then(|p| publish(desktop, session, None, None, &p, None)) {
                Ok(shot) => reply["path"] = shot["path"].clone(),
                Err(e) => reply["picture_error"] = e.message.into(),
            }
        }
        Ok((reply, nodes))
    }

    pub fn snapshot(
        desktop: &Path,
        session: &super::SessionRecord,
    ) -> Result<serde_json::Value, WeftonError> {
        capture(desktop, session, false).map(|(reply, _)| reply)
    }

    pub fn initial(
        desktop: &Path,
        session: &super::SessionRecord,
    ) -> Result<serde_json::Value, WeftonError> {
        capture(desktop, session, true).map(|(reply, _)| reply)
    }

    /// Plain text matches case-insensitively over `id role name`; `/re/`
    /// compiles a case-insensitive regex matched against the name, role, id
    /// and whole line, so `/^Submit$/` finds a button named `Submit`.
    /// Compile a `/regex/` query, or `None` for a plain-text query. Runs
    /// before the snapshot, so a bad pattern is a usage error even when the
    /// tree is empty (where the per-node match would never run).
    fn compile_query(query: &str) -> Result<Option<regex::Regex>, WeftonError> {
        let is_pattern = query.len() > 2 && query.starts_with('/') && query.ends_with('/');
        if !is_pattern {
            return Ok(None);
        }
        let pattern = &query[1..query.len() - 1];
        regex::RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .map(Some)
            .map_err(|_| {
                invalid_bilingual(
                    &format!("bad desktop regex: {query}"),
                    &format!("桌面正則錯誤：{query}"),
                    "usage_error",
                )
            })
    }

    fn match_query(node: &Node, query: &str, compiled: &Option<regex::Regex>) -> bool {
        let value = node.value.as_deref().unwrap_or_default();
        let mut line = format!("{} {} {}", node.id, node.role, node.name);
        if !value.is_empty() && value != node.name {
            line.push(' ');
            line.push_str(value);
        }
        for choice in node.choices() {
            line.push(' ');
            line.push_str(choice);
        }
        match compiled {
            Some(regex) => {
                regex.is_match(&node.name)
                    || (!value.is_empty() && regex.is_match(value))
                    || regex.is_match(&node.role)
                    || regex.is_match(&node.id)
                    || regex.is_match(&line)
            }
            None => line.to_lowercase().contains(&query.to_lowercase()),
        }
    }

    pub fn search(
        desktop: &Path,
        session: &super::SessionRecord,
        query: &str,
    ) -> Result<serde_json::Value, WeftonError> {
        if query.trim().is_empty() {
            return Err(invalid_bilingual(
                "desktop find needs a text or /regex/ query",
                "desktop find 需要文字或 /正則/ 查詢",
                "usage_error",
            ));
        }
        let compiled = compile_query(query)?;
        let (value, nodes) = capture(desktop, session, false)?;
        let epoch = value
            .get("ref_epoch")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let mut matches = Vec::new();
        let mut size = 0;
        for (index, node) in nodes.iter().enumerate() {
            // A label in a row identifies the adjacent action, e.g.
            // finding order 187 should also return that row's Ship ref.
            let adjacent = nodes.get(index.wrapping_sub(1)).is_some_and(|prev| {
                prev.role == "label"
                    && !node.editable
                    && !node.numeric
                    && !node.id.is_empty()
                    && prev.place.len() == node.place.len()
                    && prev.place.split_last().map(|p| p.1) == node.place.split_last().map(|p| p.1)
                    && match_query(prev, query, &compiled)
            });
            if adjacent || match_query(node, query, &compiled) {
                let line = node.line(epoch);
                size += line.len() + 1;
                if size > TREE_CAP_BYTES {
                    break;
                }
                matches.push(line);
            }
        }
        Ok(serde_json::json!({
            "ok": true,
            "ref_epoch": epoch,
            "display": session.display,
            "query": query,
            "matches": matches,
            "hint": value["hint"],
            "path": value["path"],
            "picture_error": value["picture_error"],
            "truncated": size>TREE_CAP_BYTES,
            "full_path": value["full_path"],
        }))
    }

    fn action_help(node: &Node, reference: &str, missing: bool) -> WeftonError {
        let choices = node.choices();
        let act = wefton_foundation::next_command::PrintedCommand::wefton(&["desktop", "act"])
            .arg(reference);
        let command = if node.editable {
            act.arg("type").arg("hello world")
        } else if let Some(first) = choices.first() {
            act.arg(first)
        } else {
            return stale_ref("no actions remain on this control. Run wefton desktop tree");
        };
        invalid_bilingual(
            &format!(
                "Available actions for {reference} are {}. Try {command}",
                choices.join(", ")
            ),
            &format!(
                "{reference} 可用動作為 {}，例如 {command}",
                choices.join("、")
            ),
            if missing {
                "usage_error"
            } else {
                "act_no_such_action"
            },
        )
    }

    fn action_index(node: &Node, action: &str) -> Option<i32> {
        let names = &node.actions;
        let lookup = |want: &str| {
            names
                .iter()
                .position(|name| !name.is_empty() && name.eq_ignore_ascii_case(want))
        };
        lookup(action)
            .or_else(|| {
                if matches!(action, "click" | "select" | "menu" | "activate") {
                    ["click", "press", "activate", "jump"]
                        .into_iter()
                        .find_map(lookup)
                        .or_else(|| {
                            let cell = node.cell?;
                            if matches!(action, "click" | "select") && !cell.mark.is_empty() {
                                lookup("toggle")
                            } else {
                                None
                            }
                        })
                } else {
                    None
                }
            })
            .map(|i| i as i32)
    }

    /// Never send keys on a failed or ambiguous SetTextContents. Only an
    /// absent interface permits the keyboard route, and focus must be ours.
    async fn edit(
        proxy: &AccessibleProxy<'_>,
        interfaces: &Proxies<'_>,
        step: &mut Step,
        node: Node,
    ) -> Result<(), WeftonError> {
        let uncertain = || engine_unavailable("edit uncertain, inspect the window before retrying");
        let valid = |s: &&str| s.chars().count() <= TEXT_LIMIT as usize;
        let input = step.value.as_deref().filter(valid).ok_or_else(uncertain)?;
        let action = step.action.as_str();
        let entry = ["text", "entry", "spin button", "combo box"].contains(&node.role.as_str());
        let single =
            entry && node.states.contains(&"single-line") && !node.states.contains(&"multi-line");
        let insert = action == "append" || action == "type" && !single;
        let mut old = node.value.ok_or_else(uncertain)?;
        if !insert && old == input {
            return Ok(());
        }
        let editor = match interfaces.editable_text().await {
            Err(AtspiError::InterfaceNotAvailable(_)) if !insert => {
                return keyboard_replace(proxy, interfaces, input).await;
            }
            other => other.map_err(|_| engine_unavailable("cannot access editable text"))?,
        };
        if insert {
            let field = interfaces.text().await.map_err(|_| uncertain())?;
            let mut pos = old.chars().count() as i32;
            if action != "append" {
                pos = field.caret_offset().await.map_err(|_| uncertain())?;
            }
            let mut offsets = old.char_indices().map(|(i, _)| i).chain([old.len()]);
            let at = offsets.nth(pos as usize).ok_or_else(uncertain)?;
            let end = pos + input.chars().count() as i32;
            let sent = editor.insert_text(pos, input, input.len() as i32).await;
            if !sent.unwrap_or(false) || !field.set_caret_offset(end).await.unwrap_or(false) {
                return Err(uncertain());
            }
            old.insert_str(at, input);
            step.value = Some(old);
        } else if !editor.set_text_contents(input).await.unwrap_or(false) {
            return Err(uncertain());
        }
        Ok(())
    }

    fn replacement_event(input: &str) -> Result<(i32, KeySynthType), WeftonError> {
        if input.chars().any(char::is_control) {
            return Err(invalid_bilingual(
                "Keyboard replacement cannot type control characters. Use plain text in this field.",
                "鍵盤取代無法輸入控制字元。請在此欄位使用純文字。",
                "usage_error",
            ));
        }
        Ok(if input.is_empty() {
            (0xff08, KeySynthType::Sym)
        } else {
            (0, KeySynthType::String)
        })
    }

    async fn keyboard_replace(
        proxy: &AccessibleProxy<'_>,
        interfaces: &Proxies<'_>,
        input: &str,
    ) -> Result<(), WeftonError> {
        let event = replacement_event(input)?;
        let unsupported =
            || engine_unavailable("cannot focus and select this field for keyboard replacement");
        let component = interfaces.component().await.map_err(|_| unsupported())?;
        let text = interfaces.text().await.map_err(|_| unsupported())?;
        if !component.grab_focus().await.unwrap_or(false) {
            return Err(unsupported());
        }
        let count = text.character_count().await.map_err(|_| unsupported())?;
        if count < 0 {
            return Err(unsupported());
        }
        if count > 0 {
            let selected = match text.get_n_selections().await {
                Ok(0) => text.add_selection(0, count).await,
                Ok(1) => text.set_selection(0, 0, count).await,
                _ => return Err(unsupported()),
            };
            if !selected.unwrap_or(false) || text.get_selection(0).await.ok() != Some((0, count)) {
                return Err(unsupported());
            }
        }
        let keys = DeviceEventControllerProxy::new(proxy.inner().connection())
            .await
            .map_err(|_| unsupported())?;
        if !proxy
            .get_state()
            .await
            .is_ok_and(|s| s.contains(State::Focused) && s.contains(State::Editable))
        {
            return Err(unsupported());
        }
        keys.generate_keyboard_event(event.0, input, event.1)
            .await
            .map_err(|_| engine_unavailable("key delivery uncertain. Check wefton desktop tree"))
    }

    fn changed_line(node: &Node) -> String {
        if node.id.is_empty() {
            node.description()
        } else {
            format!("{} {}", node.id, node.description())
        }
    }

    /// Compare the live objects, never position-dependent e-numbers. Changes
    /// to existing objects and new labels precede any removals.
    fn change(before: &[Node], after: &[Node]) -> String {
        let mut previous: std::collections::HashMap<_, _> =
            before.iter().map(|n| (n.key(), n)).collect();
        let mut changes = Vec::new();
        for node in after {
            match previous.remove(&node.key()) {
                None => changes.push(format!("{} appeared", changed_line(node))),
                Some(old)
                    if old.name != node.name
                        || old.value != node.value
                        || old.role != node.role
                        || old.states != node.states
                        || old.enabled != node.enabled
                        || old.sensitive != node.sensitive
                        || old.showing != node.showing
                        || old.editable != node.editable
                        || old.numeric != node.numeric
                        || old.selectable != node.selectable
                        || old.actions != node.actions =>
                {
                    changes.push(format!("{} changed", changed_line(node)))
                }
                _ => {}
            }
            if changes.len() == 6 {
                break;
            }
        }
        if changes.is_empty() {
            for node in before
                .iter()
                .filter(|n| previous.contains_key(&n.key()))
                .take(3)
            {
                changes.push(format!("{} disappeared", node.description()));
            }
        }
        if changes.is_empty() {
            "unchanged".into()
        } else {
            short(&changes.join(", "), 400)
        }
    }

    mod operations;
    pub use operations::perform;

    #[cfg(test)]
    mod tests {
        use super::*;

        fn node() -> Node {
            Node {
                id: "e1".into(),
                role: "push button".into(),
                name: "Submit".into(),
                bus: "b".into(),
                path: "/p".into(),
                ..Node::default()
            }
        }

        #[test]
        fn unregistered_window_beside_a_registered_app_gets_picture_guidance() {
            let editor = Window {
                title: "Editor".into(),
                ..Window::default()
            };
            let mut windows = vec![editor.clone()];
            let nodes = [Node {
                name: editor.title.clone(),
                place: vec![0, 0],
                ..node()
            }];
            assert_eq!(window_hint(&windows, &nodes, None), None);
            windows.push(Window {
                title: "Calculator".into(),
                ..Window::default()
            });
            let hint = window_hint(&windows, &nodes, Some("use key Return")).unwrap();
            assert!(hint.contains("desktop shot") && hint.contains("use key Return"));
            windows[1] = editor;
            assert!(window_hint(&windows, &nodes, None).is_some());
        }

        #[test]
        fn complete_tree_survives_display_loss_before_picture() {
            let tmp = tempfile::tempdir().unwrap();
            let session = super::super::SessionRecord {
                display: ":10".into(),
                display_number: 10,
                xvfb_pid: None,
                dbus_pid: None,
                dbus_run_pid: None,
                app_pid: None,
                bus_address: String::new(),
                starts: Default::default(),
            };
            let view = View {
                registered: true,
                nodes: vec![node()],
            };
            let (reply, nodes) = finish_capture(tmp.path(), &session, false, view).unwrap();
            assert!(reply["picture_error"].is_string());
            assert!(reply["path"].is_null());
            assert!(reply["items"][0].as_str().unwrap().contains("Submit"));
            assert!(matches(&nodes[0], "submit"));
            assert!(finish_capture(tmp.path(), &session, false, View::default()).is_err());
        }

        #[test]
        fn tree_publication_keeps_complete_recent_snapshots() {
            use std::io::{Error, Read};
            struct Broken;
            impl Read for Broken {
                fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                    Err(Error::other("interrupted tree"))
                }
            }
            let tmp = tempfile::tempdir().unwrap();
            let dir = tree_dir(tmp.path());
            let first = publish_tree(&dir, 1, &b"first"[..]).unwrap();
            assert!(publish_tree(&dir, 2, (&b"partial"[..]).chain(Broken)).is_err());
            assert!(publish_tree(&dir, 1, &b"collision"[..]).is_err());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            assert_eq!(std::fs::read(&first).unwrap(), b"first");
            std::fs::write(dir.join("notes.txt"), "keep").unwrap();
            std::fs::write(dir.join(".tree-pending-0123456789abcdef"), "partial").unwrap();
            for n in 0..KEEP_TREES + 2 {
                let mut item = node();
                item.name = n.to_string();
                let (items, _, path) = capped_items(tmp.path(), 1, &[item]).unwrap();
                assert_eq!(std::fs::read_to_string(path).unwrap(), items[0]);
            }
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), KEEP_TREES + 1);
            let alias = tmp.path().join("alias");
            std::os::unix::fs::symlink(&dir, &alias).unwrap();
            assert!(publish_tree(&alias, 3, &b"wrong directory"[..]).is_err());
            assert!(dir.join("notes.txt").exists());
            assert!(!dir.join(".tree-pending-0123456789abcdef").exists());
        }

        #[test]
        fn desktop_toggle_without_extents_keeps_its_mark_and_native_action() {
            for bounds in [None, Some((0, 0, 0, 0)), Some((i32::MAX, 0, 8, 8))] {
                let mut cell = Node {
                    role: "table cell".into(),
                    actions: vec!["toggle".into()],
                    ..node()
                }
                .with_cell(" [x]", bounds);
                cell.inherit_cell(&node().with_cell(" [ ]", Some((5, 6, 10, 10))));
                assert!(cell.line(1).contains("table cell [x]"));
                assert_eq!(cell.cell.unwrap().point, None);
                assert_eq!(action_index(&cell, "click"), Some(0));
            }
        }

        #[test]
        fn desktop_named_buttons_exclude_numeric_spinners() {
            for role in ["button", "push button", "toggle button", "spin button"] {
                let control = Node {
                    role: role.into(),
                    ..node()
                };
                assert_eq!(control.is_button(), role != "spin button");
            }
        }

        #[test]
        fn lines_carry_the_epoch() {
            assert_eq!(node().line(4), "e1@4 push button \"Submit\"");
        }

        fn matches(node: &Node, query: &str) -> bool {
            let compiled = compile_query(query).unwrap();
            match_query(node, query, &compiled)
        }

        #[test]
        fn plain_text_is_a_substring_and_regex_is_a_regex() {
            let node = node();
            assert!(matches(&node, "submit"));
            assert!(matches(&node, "push"));
            assert!(!matches(&node, "cancel"));
            // Anchors and classes behave as regex, not substrings.
            assert!(matches(&node, "/^Submit$/"));
            assert!(matches(&node, "/^sub/"));
            assert!(!matches(&node, "/^ubmi/"));
            assert!(!matches(&node, "/^Submit$extra/"));
            // A single slash or an unclosed pattern stays literal text.
            assert!(!matches(&node, "/"));
        }

        #[test]
        fn change_notes_stay_on_one_line_with_multiline_widget_text() {
            let field = Node {
                role: "custom\nentry".into(),
                name: "a\rb".into(),
                value: Some("two\nlines".into()),
                ..node()
            };
            let nodes = [field];
            for note in [
                change(&[], &nodes),
                change(&nodes, &[]),
                changed_line(&nodes[0]),
            ] {
                assert!(!note.contains(['\n', '\r']));
                assert!(note.contains(r"two\nlines"));
            }
        }

        #[test]
        fn changes_include_action_and_availability_without_text_edits() {
            let native = Node {
                actions: vec!["type".into()],
                ..node()
            };
            let editable = Node {
                editable: true,
                ..node()
            };
            assert_eq!(native.choices(), editable.choices());
            assert_ne!(change(&[native], &[editable]), "unchanged");
            for after in [
                Node {
                    actions: vec!["click".into()],
                    ..node()
                },
                Node {
                    editable: true,
                    ..node()
                },
                Node {
                    numeric: true,
                    ..node()
                },
                Node {
                    selectable: true,
                    ..node()
                },
                Node {
                    enabled: true,
                    ..node()
                },
                Node {
                    sensitive: true,
                    ..node()
                },
                Node {
                    showing: true,
                    ..node()
                },
            ] {
                assert_eq!(
                    change(&[node()], &[after]),
                    r#"e1 push button "Submit" changed"#
                );
            }
        }

        #[test]
        fn passive_results_and_changed_values_need_no_new_ref() {
            let label = Node {
                role: "label".into(),
                name: "Saved".into(),
                path: "/label".into(),
                ..Node::default()
            };
            let field = Node {
                editable: true,
                value: Some("New York".into()),
                role: "entry".into(),
                ..node()
            };
            assert!(matches(&field, "/^New York$/"));
            let before = [field.clone()];
            let after = [
                label,
                Node {
                    id: "e2".into(),
                    ..field
                },
            ];
            assert_eq!(change(&before, &after), r#"label "Saved" appeared"#);
            assert_eq!(change(&after, &after), "unchanged");
            assert_eq!(change(&after, &before), r#"label "Saved" disappeared"#);
            let dir = tempfile::tempdir().unwrap();
            let mut after = after;
            identify(dir.path(), &mut after).unwrap();
            assert!(after[0].id.is_empty());
            assert_eq!(after[1].id, "e1");
        }

        #[test]
        fn keyboard_replacement_refuses_controls_as_input_errors() {
            for text in ["a\nb", "a\tb", "\u{7f}"] {
                let Err(error) = replacement_event(text) else {
                    panic!("accepted {text:?}")
                };
                assert!(error.message.contains("control characters"));
                assert!(error.message.contains("控制字元"));
                assert_eq!(
                    error.details["reason"],
                    wefton_foundation::core_error::JsonValue::String("usage_error".into())
                );
            }
            assert!(matches!(
                replacement_event(""),
                Ok((0xff08, KeySynthType::Sym))
            ));
            assert!(matches!(
                replacement_event("東京"),
                Ok((0, KeySynthType::String))
            ));
        }

        #[test]
        fn bad_regex_is_a_usage_error() {
            let error = compile_query("/(/").unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "usage_error".into()
                ))
            );
        }

        #[test]
        fn desktop_refs_follow_live_controls_until_bus_restart() {
            let dir = tempfile::tempdir().unwrap();
            let mut original = node();
            original.actions.push("click".into());
            let epoch = identify(dir.path(), std::slice::from_mut(&mut original)).unwrap();
            let mut next = [
                Node {
                    path: "/q".into(),
                    name: "Other".into(),
                    ..original.clone()
                },
                original.clone(),
            ];
            assert_eq!(identify(dir.path(), &mut next).unwrap(), epoch);
            assert_eq!(next[1].id, "e1");
            assert_eq!(next[0].id, "e2");
            identify(dir.path(), &mut next[..1]).unwrap();
            next[1].id.clear();
            identify(dir.path(), &mut next).unwrap();
            assert_eq!(next[1].id, "e1");
            forget_refs(dir.path()).unwrap();
            assert_ne!(identify(dir.path(), &mut next).unwrap(), epoch);
            assert_eq!(next[0].id, "e3");
            assert_eq!(next[1].id, "e4");
        }
    }
}

pub(super) use inner::EMPTY_HINT;
pub use inner::{forget_refs, initial, perform, search, snapshot};
