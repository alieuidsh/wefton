//! On large lists avoid thousands of individual round trips to read
//! labels and buttons. This is one live GetItems per application per walk.
//! Value-bearing and unusual controls still need their individual proxies.
//! No cache entry is ever used for delivery of an action.
use super::{MAX_NODES, Node, State, TEXT_LIMIT, short};
use atspi::proxy::{application::ApplicationProxy, cache::CacheProxy};
use atspi::{Interface, ObjectRefOwned, Role, zbus};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Bulk {
    tried: HashSet<String>,
    nodes: HashMap<ObjectRefOwned, (Option<Node>, Vec<ObjectRefOwned>)>,
}

impl Bulk {
    pub fn take(&mut self, object: &ObjectRefOwned) -> Option<(Option<Node>, Vec<ObjectRefOwned>)> {
        self.nodes.remove(object)
    }

    pub async fn load(&mut self, connection: &zbus::Connection, children: &[ObjectRefOwned]) {
        if children.len() < 48 || self.tried.len() >= 8 {
            return;
        }
        let Some(bus) = children[0].name_as_str() else {
            return;
        };
        if !self.tried.insert(bus.to_owned()) {
            return;
        }
        let fetch = async {
            let app = ApplicationProxy::builder(connection)
                .destination(bus)?
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?;
            // The GTK bridge registers Cache on this first request.
            // Ignore the returned address. Stay on the private bus.
            let _ = app.get_application_bus_address().await;
            let cache = CacheProxy::builder(connection)
                .destination(bus)?
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?;
            let reply = cache.inner().call_method("GetItems", &()).await?;
            if reply.body().len() > 512 * 1024 {
                return Err(zbus::Error::ExcessData);
            }
            reply.body().deserialize::<Vec<atspi::CacheItem>>()
        };
        let Ok(Ok(items)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), fetch).await
        else {
            return;
        };
        if items.len() + self.nodes.len() > MAX_NODES {
            return;
        }
        let mut rows = HashMap::<_, Vec<_>>::new();
        for item in &items {
            if item.object.name_as_str() != Some(bus) {
                return;
            }
            rows.entry(item.parent.clone())
                .or_default()
                .push((item.index, item.object.clone()));
        }
        let fields = items
            .iter()
            .any(|i| i.states.contains(State::Editable) || i.role == Role::SpinButton);
        for item in items {
            let mut children = rows.remove(&item.object).unwrap_or_default();
            if item.children != children.len() as i32 {
                continue;
            }
            children.sort_by_key(|(index, _)| *index);
            if children
                .iter()
                .enumerate()
                .any(|(i, (n, _))| *n != i as i32)
            {
                continue;
            }
            let states = item.states;
            if fields && item.role == Role::Label
                || states.contains(State::Defunct)
                || !states.contains(State::Visible)
                || states.contains(State::Editable)
                || states.contains(State::Selectable)
                || item.ifaces.contains(Interface::Value)
            {
                continue;
            }
            let action = item.ifaces.contains(Interface::Action);
            let name = item.short_name.trim();
            let node = match item.role {
                Role::Filler if !action && name.is_empty() => None,
                Role::Label | Role::Button
                    if children.is_empty()
                        && !name.is_empty()
                        && action == (item.role == Role::Button) =>
                {
                    Some(Node {
                        role: item.role.name().into(),
                        name: short(name, TEXT_LIMIT as usize),
                        bus: bus.into(),
                        path: item.object.path_as_str().into(),
                        states: [
                            State::Focused,
                            State::Checked,
                            State::Pressed,
                            State::Expanded,
                            State::Selected,
                        ]
                        .into_iter()
                        .filter(|s| states.contains(*s))
                        .map(|s| s.to_static_str())
                        .collect(),
                        actions: if action { vec!["click".into()] } else { vec![] },
                        showing: states.contains(State::Showing),
                        enabled: states.contains(State::Enabled),
                        sensitive: states.contains(State::Sensitive),
                        ..Node::default()
                    })
                }
                _ => continue,
            };
            self.nodes.insert(
                item.object,
                (node, children.into_iter().map(|(_, o)| o).collect()),
            );
        }
    }
}
