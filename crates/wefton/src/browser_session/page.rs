use super::*;

/// The page target the user means: the page whose address matches the
/// session's current page, else the first non-blank page, else the
/// first page. Pure over the target list so it can be tested directly.
pub fn preferred_target(targets: &serde_json::Value, wanted_url: &str) -> Option<String> {
    let items = targets.get("targetInfos")?.as_array()?;
    let mut first: Option<String> = None;
    let mut first_live: Option<String> = None;
    for item in items {
        if item.get("type").and_then(|value| value.as_str()) != Some("page") {
            continue;
        }
        let Some(id) = item.get("targetId").and_then(|value| value.as_str()) else {
            continue;
        };
        if first.is_none() {
            first = Some(id.to_owned());
        }
        let url = item
            .get("url")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        if !wanted_url.is_empty() && url == wanted_url {
            return Some(id.to_owned());
        }
        if first_live.is_none() && !url.is_empty() && url != "about:blank" {
            first_live = Some(id.to_owned());
        }
    }
    first_live.or(first)
}

/// One connected page: the CDP client plus the attached session.
pub struct PageSession {
    pub client: crate::browser_cdp::CdpClient,
    pub session: String,
}

/// Connect over the space socket and attach to the preferred page,
/// creating a blank page when the browser has none yet.
pub fn connect(running: &RunningBrowser) -> Result<PageSession, WeftonError> {
    let mut client = crate::browser_cdp::CdpClient::connect(&running.lay.sock, &running.token)?;
    let recorded = read_session(&running.lay.session_file).unwrap_or_default();
    let text = |key: &str| {
        recorded
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let (wanted_target, wanted_url) = (text("target_id"), text("url"));
    let targets = client.call("Target.getTargets", serde_json::json!({}), None)?;
    // The page the last open created is the page every later verb
    // drives, as long as it still exists.
    let opened = targets
        .get("targetInfos")
        .and_then(|value| value.as_array())
        .is_some_and(|items| {
            items.iter().any(|item| {
                !wanted_target.is_empty()
                    && item.get("targetId").and_then(|value| value.as_str())
                        == Some(wanted_target.as_str())
            })
        });
    let preferred = if opened {
        Some(wanted_target)
    } else {
        preferred_target(&targets, &wanted_url)
    };
    let target = match preferred {
        Some(target) => target,
        None => {
            let created = client.call(
                "Target.createTarget",
                serde_json::json!({"url": "about:blank"}),
                None,
            )?;
            created
                .get("targetId")
                .and_then(|value| value.as_str())
                .ok_or_else(|| engine_err("createTarget returned no id"))?
                .to_owned()
        }
    };
    let session = client.attach(&target)?;
    let _ = client.call("Page.enable", serde_json::json!({}), Some(&session));
    Ok(PageSession { client, session })
}

pub fn open_url(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    url: &str,
    network: wefton_contracts::platform_policy_records::NetworkMode,
    scope: &OpenScope,
) -> Result<SnapResult, WeftonError> {
    use wefton_contracts::platform_policy_records::NetworkMode;
    let lay = layout(data_dir, space, keep);
    let (address, kind) = match network {
        NetworkMode::None => {
            // In an isolated namespace only pages inside the space
            // (file://) open in practice: a loopback address would
            // reach only listeners inside the browser's own namespace,
            // never the agent's servers, so it is refused up front
            // with everything else. The address is decoded and the
            // file opened beneath the space before anything starts.
            // A space file is not a project page: no bind, no private
            // access.
            (
                crate::web_fetch::confined_file_url(&lay.root, url)?,
                crate::web_fetch::PageKind::Public,
            )
        }
        NetworkMode::Allowlist => {
            return Err(err(
                ErrorCode::Forbidden,
                wefton_isolation_backends::network_allowlist::ALLOWLIST_MESSAGE_EN,
                wefton_isolation_backends::network_allowlist::ALLOWLIST_MESSAGE_ZH,
                "network_denied",
            ));
        }
        // A person with the full network opens this machine's own
        // pages and project files; every other caller keeps the one
        // strict check.
        NetworkMode::Full if scope.human => crate::web_fetch::check_person_open_url(
            data_dir,
            &lay.root,
            scope.file_root.as_deref(),
            url,
        )?,
        NetworkMode::Full => (
            crate::web_fetch::check_fetch_url(url)?.url.to_string(),
            crate::web_fetch::PageKind::Public,
        ),
    };
    let scope = launch_scope(scope, network.clone(), kind);
    let running = ensure_running(data_dir, space, keep, network, &scope)?;
    show(running, data_dir, space, keep, &address)
}

/// Point one new page of a running browser at `address` and read it.
pub(super) fn show(
    running: RunningBrowser,
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    address: &str,
) -> Result<SnapResult, WeftonError> {
    let downloads = running.lay.downloads.to_string_lossy().into_owned();
    let recorded = read_session(&running.lay.session_file).unwrap_or_default();
    let mut client = crate::browser_cdp::CdpClient::connect(&running.lay.sock, &running.token)?;
    // A kept profile always uses its persistent default context, the
    // same one on every open. Without --keep each open gets a fresh
    // context (Target.createBrowserContext), so cookies and storage of
    // one open never reach the next; the previous one is disposed.
    let context_id = if keep.is_some() {
        None
    } else {
        if let Some(previous) = recorded.get("context_id").and_then(|value| value.as_str()) {
            let _ = client.call(
                "Target.disposeBrowserContext",
                serde_json::json!({"browserContextId": previous}),
                None,
            );
        }
        let context = client.call(
            "Target.createBrowserContext",
            serde_json::json!({"disposeOnDetach": false}),
            None,
        )?;
        Some(
            context
                .get("browserContextId")
                .and_then(|value| value.as_str())
                .ok_or_else(|| engine_err("createBrowserContext returned no id"))?
                .to_owned(),
        )
    };
    // Downloads land in the space downloads dir and nowhere else.
    let mut download = serde_json::json!({
        "behavior": "allow",
        "downloadPath": downloads,
        "eventsEnabled": false,
    });
    let mut create = serde_json::json!({"url": "about:blank"});
    if let Some(context_id) = &context_id {
        download["browserContextId"] = serde_json::json!(context_id);
        create["browserContextId"] = serde_json::json!(context_id);
    }
    let _ = client.call("Browser.setDownloadBehavior", download, None);
    let created = client.call("Target.createTarget", create, None)?;
    let target = created
        .get("targetId")
        .and_then(|value| value.as_str())
        .ok_or_else(|| engine_err("createTarget returned no id"))?
        .to_owned();
    let session = client.attach(&target)?;
    // Every later verb drives exactly this page.
    touch_session(
        &running.lay,
        serde_json::json!({
            "target_id": target,
            "context_id": context_id,
            "url": address,
        }),
    )?;
    let _ = client.call("Page.enable", serde_json::json!({}), Some(&session));
    let navigation = client.call(
        "Page.navigate",
        serde_json::json!({"url": address}),
        Some(&session),
    )?;
    if navigation
        .get("errorText")
        .and_then(|value| value.as_str())
        .is_some_and(|error| !error.is_empty())
    {
        return Err(err(
            ErrorCode::IoError,
            "Browser navigation failed; check the address and try again.",
            "瀏覽器導覽失敗；請檢查網址後再試。",
            "navigation_failed",
        ));
    }
    client.wait_event(
        &session,
        "Page.loadEventFired",
        std::time::Duration::from_secs(30),
    );
    drop(client);
    snap(data_dir, space, keep)
}
