use super::*;

// Keep identity in the document. A WeakMap neither mutates the page nor
// gives a clone its source's reference. The session holds only the counter.
pub(crate) const TARGET_JS: &str = r#"
  const isPwd = el => el.localName === 'input' && String(el.type).toLowerCase() === 'password';
  const visible = el => {
    if (!el || !el.isConnected || el.disabled || el.type === 'hidden' || el.matches(':disabled')) return false;
    let depth = 0;
    for (let n = el; n; n = n.parentElement) {
      if (++depth > 256 || n.hasAttribute('hidden') || n.hasAttribute('inert') ||
          (n.localName === 'dialog' && !n.hasAttribute('open'))) return false;
      const s = getComputedStyle(n);
      if (s.display === 'none' || s.visibility === 'hidden' || s.visibility === 'collapse' ||
          s.opacity === '0' || (n === el && s.pointerEvents === 'none')) return false;
    }
    return true;
  };
  const interactive = el => {
    if (el.matches('a,button,input,select,textarea,summary,[contenteditable="true"],[tabindex],label[for]')) return true;
    if (/^(button|link|textbox|checkbox|radio|switch|tab|menuitem|menuitemcheckbox|menuitemradio|option|combobox|slider|spinbutton|treeitem|searchbox)$/i.test(el.getAttribute('role'))) return true;
    const listens = n => ['click','mousedown','mouseup','pointerdown','pointerup'].some(t =>
      typeof n['on'+t] === 'function' || n.hasAttribute('on'+t) || globalThis.__obscura_hasListener?.(n,t));
    if (listens(el)) return true;
    if ((el.localName === 'li' || (el.localName === 'span' && el.parentElement?.childElementCount > 1)) && !el.closest('button,a,input,label')) {
      let n = el.parentElement;
      for (let i=0; i<6 && n && n !== document.body; i++, n=n.parentElement) {
        if (listens(n)) return true;
      }
    }
    return getComputedStyle(el).cursor === 'pointer' && getComputedStyle(el.parentElement).cursor !== 'pointer';
  };
  const describe = el => el ? (el.localName + (el.id ? '#' + el.id : '')).slice(0,80).toWellFormed() : 'nothing';
  const activate = (el,p) => {
    if (p.shape) for (const type of ['pointerdown','mousedown','pointerup','mouseup']) {
      if (!el.isConnected) return;
      const EventType = type.startsWith('pointer') ? PointerEvent : MouseEvent;
      el.dispatchEvent(new EventType(type,{bubbles:true,cancelable:true,clientX:p.x,clientY:p.y}));
    }
    if (el.isConnected) el.click();
  };
  const clickablePoint = el => {
    const p = pointAt(el);
    if (p.miss) return p;
    for (let n = el; n && n !== document.body; n = n.parentElement) {
      if (interactive(n)) return p;
    }
    return {miss:describe(el) + ' (no clickable control)'};
  };
  const pointAt = el => {
    if (!visible(el)) return {miss:'hidden or disabled'};
    // The built-in renderer paints SVG as one image and hit-tests its
    // viewport. Dispatch to the referenced shape only if that image is on top.
    const svg = el.closest('svg');
    const box = svg || el;
    const r = box.getBoundingClientRect();
    if (!(r.width > 0 && r.height > 0)) return {miss:'empty box'};
    let center, overlap;
    for (const [u,v] of [[.5,.5],[.1,.1],[.9,.9],[.1,.9],[.9,.1]]) {
      const x = r.left + u*r.width, y = r.top + v*r.height;
      const hit = document.elementFromPoint(x,y);
      if (hit && (hit === box || box.contains(hit))) return {x,y,shape:!!svg && svg !== el};
      if (u === .5) center = describe(hit);
      // Obscura unions inline fragments across lines and can put a
      // following in-flow block above a float. Never bypass an overlay.
      if (hit && box === el && el.matches('span,li') && interactive(el) &&
          getComputedStyle(hit).position === 'static') {
        const s = getComputedStyle(el);
        if ((s.display === 'inline' && hit.parentElement === el.parentElement &&
             getComputedStyle(hit).display === 'inline') ||
            (['left','right'].includes(s.float) && el.parentElement?.nextElementSibling?.contains(hit) &&
             getComputedStyle(el.parentElement.nextElementSibling).position === 'static')) {
          overlap = {x,y,shape:true};
        }
      }
    }
    return overlap || {miss:center};
  };
  // Beyond the viewport a person scrolls and clicks. The snapshot lists
  // those too; every click path scrolls the target into view first and
  // hit-tests again, so a clipped box still refuses instead of misclicking.
  const offscreen = el => {
    const box = el.closest('svg') || el;
    const r = box.getBoundingClientRect();
    if (!(r.width > 0 && r.height > 0) || !visible(el)) return false;
    for (let n = box.parentElement; n && n !== document.body; n = n.parentElement) {
      const port = n.getBoundingClientRect();
      if ((r.bottom <= port.top || r.top >= port.bottom) && n.scrollHeight > n.clientHeight &&
          ['scroll','auto'].includes(getComputedStyle(n).overflowY)) return true;
    }
    const w = globalThis.innerWidth || 1280, h = globalThis.innerHeight || 720;
    return r.right <= 0 || r.bottom <= 0 || r.left >= w || r.top >= h;
  };
"#;

/// Options of one snapshot: the advertised `--all`, `--interactive`,
/// `--depth` and `--scope` flags. The default snapshot reads the page
/// text and the interactive elements, short and capped; `--interactive`
/// is the old short element list on its own; `--all` lists everything.
#[derive(Clone, Default)]
pub struct SnapOptions {
    pub all: bool,
    pub interactive: bool,
    pub depth: Option<u32>,
    pub scope: Option<String>,
}

/// Page text characters and default element lines before the snapshot
/// says where the rest is.
pub const SNAP_TEXT_CAP: usize = 1500;
/// Bound the text returned from the page for the file and find, in JS
/// string units. The inline character limit is applied in Rust.
const SNAP_FILE_TEXT_CAP: usize = 64 * 1024;
/// Element lines of a default snapshot before the `more with ...` trailer.
pub const SNAP_ITEM_CAP: usize = 60;
/// Element lines of an `--all` or `--interactive` snapshot.
const SNAP_FULL_ITEM_CAP: usize = 500;

/// Build the snapshot script for `options`. With `all`, every visible
/// element is listed; with `interactive` (or by default) only the
/// interactive ones; `depth` limits how far below the root elements
/// may sit; `scope` restricts the listing to one referenced subtree.
/// The next unused number also survives navigation to a new document.
pub fn snap_js(options: &SnapOptions, next: u64) -> String {
    let config = serde_json::json!({
        "next": next,
        "all": options.all,
        "interactive": options.interactive,
        "depth": options.depth,
        "scope": options.scope,
    });
    format!(
        r#"() => {{
  const CFG = {config};
{TARGET_JS}
  if (!CFG.next && !document.__weftonRefs) return JSON.stringify({{text:document.body?.innerText?.slice(0,{TEXT}),items:[]}});
  const state = document.__weftonRefs ??= (() => {{
    const ids = new WeakMap();
    return {{
      next: CFG.next,
      id(el, allocate) {{
        if (!allocate) return ids.get(el) || '?';
        if (!ids.has(el)) ids.set(el, 'e' + this.next++);
        return ids.get(el);
      }},
      get(ref) {{
        const walk = document.createTreeWalker(document, 1);
        for (let i = 0; i < 20000; i++) {{
          const el = walk.nextNode();
          if (!el || ids.get(el) === ref) return el;
        }}
      }}
    }};
  }})();
  const root = CFG.scope ? state.get(CFG.scope) : document.body;
  if (!root) return JSON.stringify({{scope_missing:!!CFG.scope,items:[]}});
  const wantText = !CFG.all && !CFG.interactive;
  let text = '';
  let text_cut = false;
  if (wantText && root.innerText) {{
    text = root.innerText.replace(/[ \t]+\n/g, '\n').replace(/\n{{3,}}/g, '\n\n').trim();
    text_cut = text.length > {TEXT};
    // JS slice can split a surrogate pair. JSON with an unpaired
    // surrogate would make the whole snapshot unreadable.
    text = text.slice(0, {TEXT}).toWellFormed();
  }}
  const depthOf = el => {{
    let d = 0;
    for (let n = el; n && n !== root && d <= 256; n = n.parentElement) d++;
    return d;
  }};
  const cap = (CFG.all || CFG.interactive) ? {FULL} : {SHORT};
  const picked = new Map();
  let drawing, blocks = 0, examined = 0;
  const walk = document.createTreeWalker(root, 1);
  let more = 0;
  for (let i = 0; i < 20000; i++) {{
    const el = walk.nextNode();
    if (!el) break;
    if (CFG.depth !== null && depthOf(el) > CFG.depth) continue;
    if (wantText && examined < 512 && (el.matches('canvas,svg') ||
        (el.matches('div,span,i') && !el.firstChild))) {{
      examined++;
      const image = el.matches('canvas,svg'), s = getComputedStyle(el);
      if ((image || parseFloat(s.borderTopWidth) > 0 ||
           (s.backgroundColor && !['transparent','rgba(0, 0, 0, 0)'].includes(s.backgroundColor))) && !pointAt(el).miss) {{
        const r = el.getBoundingClientRect();
        blocks += image ? 2 : 1;
        const [l,t,x,y] = drawing || [Infinity,Infinity,-Infinity,-Infinity];
        drawing = [Math.min(l,r.left),Math.min(t,r.top),Math.max(x,r.right),Math.max(y,r.bottom)];
      }}
    }}
    if (!CFG.all && !interactive(el) && !el.matches('dialog[open],[role="dialog"]')) continue;
    if (pointAt(el).miss && !offscreen(el)) continue;
    if (picked.size >= cap) {{ more++; continue; }}
    let kind = el.localName;
    const role = el.getAttribute('role');
    const input = kind === 'input', field = input || kind === 'textarea' || kind === 'select';
    const type = String(el.type || 'text').toLowerCase();
    if (input) kind += ' ' + (type === 'input' ? 'text' : type);
    else if (role && role !== 'presentation') kind += ' ' + role;
    if (field && el.readOnly) kind += ' readonly';
    if (input && /^(radio|checkbox)$/.test(type)) kind += el.checked ? ' checked' : ' unchecked';
    for (const state of ['checked','selected','expanded','pressed']) {{
      const v = el.getAttribute('aria-'+state);
      if (v) kind += ' '+state+'='+v;
    }}
    if (el.localName === 'textarea' && (el.matches('.ui-resizable') || (el.style.resize || getComputedStyle(el).resize) !== 'none')) {{
      const r = el.getBoundingClientRect();
      kind += ' '+Math.round(r.width)+'x'+Math.round(r.height)+' corner '+Math.floor(r.right-2)+','+Math.floor(r.bottom-2);
    }}
    kind = kind.slice(0,80).toWellFormed();
    if (el.matches('.ui-slider-handle,[role=slider]')) {{
      const r = el.getBoundingClientRect();
      let opts;
      try {{ opts = globalThis.jQuery?.(el.parentElement).data('ui-slider')?.options; }} catch {{}}
      const val = (name,key=name) => String(el.getAttribute('aria-value'+name) ?? opts?.[key] ?? '?').slice(0,12).toWellFormed();
      kind += ' handle '+Math.round(r.left+r.width/2)+','+Math.round(r.top+r.height/2)+
        ' min='+val('min')+' max='+val('max')+' value='+val('now','value')+' press ArrowLeft or press ArrowRight';
    }}
    const by = el.getAttribute('aria-labelledby')?.trim().split(/\s+/,4);
    const name = el.getAttribute('aria-label') || by?.map(id => document.getElementById(id)?.innerText).join(' ').trim() ||
        (field && el.labels?.[0]?.innerText);
    const value = isPwd(el) ? '' : el.value;
    const label = String((field && name ? [name,value].filter(Boolean).join(' ') : '') ||
        (field ? value : el.innerText) || name || value || el.getAttribute('placeholder') ||
        el.getAttribute('name') || [el.id, el.getAttribute('class')].filter(Boolean).join(' ')).trim().replace(/\s+/g, ' ').slice(0,80).toWellFormed();
    // A delegated list or a pointer wrapper around the very same
    // control is less useful than the inner target. Keep distinct actions.
    if (!CFG.all) {{
      for (let n = el.parentElement; n && n !== root; n = n.parentElement) {{
        const parent = picked.get(n);
        if (parent && (['ul','ol'].includes(n.localName) ||
            (['span','div','li'].includes(n.localName) && parent.text === label && label))) picked.delete(n);
      }}
    }}
    picked.set(el, {{kind,text:label}});
  }}
  if (blocks >= 2) {{
    const [l,t,x,y] = drawing.map(Math.round);
    text = 'drawn area '+(x-l)+'x'+(y-t)+' at '+l+','+t+': look at it with browser shot\n'+text;
  }}
  const items = Array.from(picked, ([el,item]) => ({{ref:state.id(el, CFG.next),...item}}));
  for (const item of items) if (item.kind.startsWith('textarea ') && item.kind.includes(' corner '))
    item.kind += ' wefton browser act '+item.ref+' drag by 20,20';
  return JSON.stringify({{url:location.href,title:document.title.toWellFormed(),text,text_cut,items,more,next:state.next}});
}}"#,
        TEXT = SNAP_FILE_TEXT_CAP,
        SHORT = SNAP_ITEM_CAP,
        FULL = SNAP_FULL_ITEM_CAP,
    )
}

// A comparison must not publish refs, advance the epoch or persist form data.
pub(crate) fn observe(page: &mut PageSession) -> Result<Vec<String>, WeftonError> {
    let script = snap_js(&SnapOptions::default(), 0);
    let raw = page.client.eval_fn_string(&page.session, &script)?;
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(engine_err)?;
    Ok(snap_lines(
        v["text"].as_str().unwrap_or_default(),
        v["items"].as_array().map_or(&[], Vec::as_slice),
        v["more"].as_u64().unwrap_or(0),
        false,
    ))
}

pub(crate) fn change(before: &[String], after: &[String]) -> String {
    use std::collections::HashSet;
    fn reference(line: &str) -> Option<u64> {
        line.split_once(' ')?.0.strip_prefix('e')?.parse().ok()
    }
    for (from, to, removed) in [(before, after, false), (after, before, true)] {
        let old: HashSet<_> = from.iter().collect();
        let refs: HashSet<_> = from.iter().filter_map(|s| reference(s)).collect();
        let mut parts = Vec::new();
        for line in to.iter().filter(|s| !s.is_empty() && !old.contains(s)) {
            let verb = if removed {
                "disappeared"
            } else if reference(line).is_some_and(|id| refs.contains(&id)) {
                "changed"
            } else {
                "appeared"
            };
            parts.push(format!("{line} {verb}"));
            if parts.len() == if removed { 3 } else { 6 } {
                break;
            }
        }
        if !parts.is_empty() {
            let held = wefton_foundation::redact::held_value_registry();
            let clean = wefton_foundation::redact::scrub_secrets(&parts.join(", "), &held);
            return clean.chars().take(400).collect();
        }
    }
    "nothing changed".into()
}

pub struct SnapResult {
    pub change: Option<String>,
    pub url: String,
    pub title: String,
    pub items: Vec<serde_json::Value>,
    pub lines: Vec<String>,
    pub preview: Option<String>,
    pub epoch: u64,
}

/// Lines of one snapshot reply: the page text first, then the element
/// lines, then where the rest is when the snapshot was capped. Pure, so
/// the caps and the `more with ...` trailer are unit-tested without a
/// running browser.
pub fn snap_lines(
    text: &str,
    items: &[serde_json::Value],
    more: u64,
    text_cut: bool,
) -> Vec<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    lines.extend(items.iter().map(|item| {
        format!(
            "{} {} \"{}\"",
            item.get("ref").and_then(|v| v.as_str()).unwrap_or("?"),
            item.get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("element"),
            item.get("text").and_then(|v| v.as_str()).unwrap_or("")
        )
    }));
    if more > 0 {
        lines.push(format!(
            "… and {more} more elements: snap --all lists them all, snap --scope <ref> narrows to one part"
        ));
    }
    if text_cut {
        lines.push("… text cut here, see the full snapshot file for more".to_owned());
    }
    lines
}

pub fn snap(data_dir: &Path, space: &str, keep: Option<&str>) -> Result<SnapResult, WeftonError> {
    snap_with_options(data_dir, space, keep, &SnapOptions::default())
}

pub fn snap_with_options(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    options: &SnapOptions,
) -> Result<SnapResult, WeftonError> {
    if let Some(scope) = &options.scope {
        check_reference(scope)?;
    }
    let running = ensure_existing(data_dir, space, keep)?;
    let saved = read_session(&running.lay.session_file).unwrap_or_default();
    let next = saved["next_ref"].as_u64().unwrap_or(1);
    let script = snap_js(options, next);
    let mut page = connect(&running)?;
    let result = page.client.eval_fn_string(&page.session, &script)?;
    let parsed: serde_json::Value = serde_json::from_str(&result).map_err(engine_err)?;
    if parsed.get("scope_missing") == Some(&serde_json::Value::Bool(true)) {
        return Err(err(
            ErrorCode::StaleEpoch,
            "The page has changed; take a new snapshot first.",
            "頁面已變更，請先重新取得快照。",
            "stale_ref",
        ));
    }
    let items = parsed
        .get("items")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    let text = parsed
        .get("text")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let more = parsed
        .get("more")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let text_cut = parsed
        .get("text_cut")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let preview = text
        .char_indices()
        .nth(SNAP_TEXT_CAP)
        .map(|(end, _)| snap_lines(&text[..end], &items, more, true).join("\n"));
    let mut lines = snap_lines(text, &items, more, false);
    if text_cut {
        lines.push(
            "… page text exceeds the snapshot limit. Use snap --scope <ref> to narrow it.".into(),
        );
    }
    let url = parsed
        .get("url")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    let title = parsed
        .get("title")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    let epoch = saved["ref_epoch"].as_u64().unwrap_or(0).saturating_add(1);
    let next = parsed["next"].as_u64().unwrap_or(next).max(next);
    touch_session(
        &running.lay,
        serde_json::json!({"url": url, "title": title, "next_ref": next, "ref_epoch": epoch}),
    )?;
    Ok(SnapResult {
        change: None,
        url,
        title,
        items,
        lines,
        preview,
        epoch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap_item(reference: &str, kind: &str, text: &str) -> serde_json::Value {
        serde_json::json!({"ref": reference, "kind": kind, "text": text})
    }

    #[test]
    fn unit_snap_default_reads_text_then_elements() {
        let lines = snap_lines(
            "first line\nsecond line",
            &[snap_item("e1", "button", "Go")],
            0,
            false,
        );
        assert_eq!(lines, vec!["first line", "second line", "e1 button \"Go\""]);
    }

    #[test]
    fn unit_snap_capped_snapshot_names_where_the_rest_is() {
        let lines = snap_lines("text", &[snap_item("e1", "a", "x")], 7, true);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("7 more elements") && line.contains("snap --all")),
            "elements trailer missing: {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("full snapshot file")),
            "text trailer missing: {lines:?}"
        );
    }

    #[test]
    fn unit_snap_interactive_list_has_no_text_or_trailer() {
        let lines = snap_lines("", &[snap_item("e1", "button", "Go")], 0, false);
        assert_eq!(lines, vec!["e1 button \"Go\""]);
    }

    #[test]
    fn unit_snap_script_honours_options() {
        let default = snap_js(&SnapOptions::default(), 1);
        assert!(default.contains("a,button,input"));
        let wide = snap_js(
            &SnapOptions {
                all: true,
                interactive: false,
                depth: Some(2),
                scope: Some("e3".into()),
            },
            1,
        );
        assert!(wide.contains("\"all\":true"));
        assert!(wide.contains("\"depth\":2"));
        assert!(wide.contains("\"scope\":\"e3\""));
        assert!(wide.contains("CFG.all"));
        assert!(wide.contains("depthOf"));
    }

    #[test]
    fn unit_snap_script_keeps_identity_out_of_markup() {
        let script = snap_js(&SnapOptions::default(), 42);
        assert!(script.contains("new WeakMap()"));
        assert!(script.contains("\"next\":42"));
        assert!(!script.contains("data-wefton-ref"));
        assert!(script.contains("elementFromPoint"));
    }

    #[test]
    fn unit_snap_scope_must_be_a_reference() {
        let root = std::env::temp_dir().join(format!("wefton-scope-check-{}", std::process::id()));
        let scoped = |scope: &str| SnapOptions {
            scope: Some(scope.into()),
            ..SnapOptions::default()
        };
        let code = |scope: &str| match snap_with_options(&root, "space", None, &scoped(scope)) {
            Ok(_) => None,
            Err(error) => Some(error.code),
        };
        assert_eq!(code("x\".remove()//"), Some(ErrorCode::InvalidInput));
        assert_eq!(code("e3"), Some(ErrorCode::IoError));
        let _ = std::fs::remove_dir_all(&root);
    }
}
