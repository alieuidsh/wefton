use super::*;

/// A reference is `e` and a number; anything else could change the meaning of
/// the script it is placed in.
pub(crate) fn check_reference(reference: &str) -> Result<(), WeftonError> {
    if !reference.strip_prefix('e').is_some_and(|rest| {
        (1..=16).contains(&rest.len()) && rest.bytes().all(|ch| ch.is_ascii_digit())
    }) {
        return Err(err(
            ErrorCode::InvalidInput,
            "The element reference is not valid; take a new snapshot.",
            "元素編號無效，請重新取得快照。",
            "stale_ref",
        ));
    }

    Ok(())
}

fn stale_ref() -> WeftonError {
    err(
        ErrorCode::StaleEpoch,
        "The referenced element is gone.",
        "元素已不存在。",
        "stale_ref",
    )
}

fn mouse_action(
    page: &mut PageSession,
    target: &str,
    action: &str,
    value: Option<&str>,
) -> Result<(), WeftonError> {
    let point = |page: &mut PageSession, target: &str, click: bool, align: &str| {
        let script = format!(
            r#"() => {{
            {TARGET_JS}
            let el = {target};
            if (!el) return '';
            if (!{click} && el.matches('.ui-slider')) el = el.querySelector('.ui-slider-handle') || el;
            if ('{align}') el.scrollIntoView({{block:'{align}'}});
            const p = {click} ? clickablePoint(el) : pointAt(el);
            if (!{click} && !p.miss && el.localName === 'textarea') {{
              const r = el.getBoundingClientRect(), x = Math.floor(r.right-2), y = Math.floor(r.bottom-2);
              const hit = document.elementFromPoint(x,y);
              if (hit === el || (hit?.matches('.ui-resizable-handle') && el.parentElement.contains(hit))) return JSON.stringify({{x,y}});
              return JSON.stringify({{miss:describe(hit)}});
            }}
            if (p.shape && {click}) activate(el,p);
            return JSON.stringify(p);
        }}"#
        );
        let raw = page.client.eval_fn_string(&page.session, &script)?;
        if raw.is_empty() {
            return Err(stale_ref());
        }
        let p: serde_json::Value = serde_json::from_str(&raw).map_err(engine_err)?;
        if let Some(hit) = p["miss"].as_str() {
            return Err(err(
                ErrorCode::InvalidInput,
                &format!("Click missed. At the target: {hit}."),
                &format!("未點中。目標位置：{hit}。"),
                "click_missed",
            ));
        }
        let x = p["x"].as_f64().ok_or_else(stale_ref)?;
        let y = p["y"].as_f64().ok_or_else(stale_ref)?;
        Ok((x, y, p["shape"] == true))
    };
    let (x, y, shape) = point(page, target, action == "click", "center")?;
    if shape && action == "click" {
        return Ok(());
    }
    let (end_x, end_y) = if action == "drag" {
        let dest = value.unwrap_or_default();
        if dest.starts_with('e') {
            check_reference(dest)?;
            let (a, b, _) = point(
                page,
                &format!("document.__weftonRefs?.get('{dest}')"),
                false,
                "nearest",
            )?;
            // Revealing the destination may have moved the source. Recheck without scrolling.
            let (x, y, _) = point(page, target, false, "")?;
            return dispatch_mouse(page, action, (x, y), (a, b));
        } else if let Some((dx, dy)) = dest.strip_prefix("by:").and_then(drag_delta) {
            (x + dx, y + dy)
        } else {
            drag_delta(dest).ok_or_else(stale_ref)?
        }
    } else {
        (x, y)
    };
    dispatch_mouse(page, action, (x, y), (end_x, end_y))
}

fn dispatch_mouse(
    page: &mut PageSession,
    action: &str,
    (x, y): (f64, f64),
    (end_x, end_y): (f64, f64),
) -> Result<(), WeftonError> {
    if action == "drag" {
        let resize = format!(
            r#"() => {{
          const el = document.elementFromPoint({x},{y});
          if (el?.localName !== 'textarea' || el.disabled) return '';
          const r = el.getBoundingClientRect(), s = getComputedStyle(el);
          const mode = el.style.resize || s.resize;
          if (r.right-({x}) > 10 || r.bottom-({y}) > 10 || mode === 'none') return '';
          if (mode !== 'vertical') el.style.width = Math.max(1,(parseFloat(s.width)||r.width)+{end_x}-({x}))+'px';
          if (mode !== 'horizontal') el.style.height = Math.max(1,(parseFloat(s.height)||r.height)+{end_y}-({y}))+'px';
          return 'resized';
        }}"#
        );
        if page.client.eval_fn_string(&page.session, &resize)? == "resized" {
            return Ok(());
        }
    }
    let mut send = |kind: &str, x: f64, y: f64| {
        let buttons = u8::from(kind != "mouseReleased");
        page.client.call(
            "Input.dispatchMouseEvent",
            serde_json::json!({
                "type": kind, "x": x, "y": y, "button": "left",
                "buttons": buttons, "clickCount": 1
            }),
            Some(&page.session),
        )
    };
    send("mousePressed", x, y)?;
    if action == "drag" {
        for i in 1..=10 {
            let t = f64::from(i) / 10.0;
            if let Err(error) = send("mouseMoved", x + (end_x - x) * t, y + (end_y - y) * t) {
                let _ = send("mouseReleased", end_x, end_y);
                return Err(error);
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    }
    send("mouseReleased", end_x, end_y)?;
    Ok(())
}

pub(crate) fn drag_delta(dest: &str) -> Option<(f64, f64)> {
    let (dx, dy) = dest.split_once(',')?;
    Some((
        f64::from(dx.parse::<i16>().ok()?),
        f64::from(dy.parse::<i16>().ok()?),
    ))
}

fn act_point(
    data_dir: &Path,
    space: &str,
    reference: &str,
    action: &str,
    value: Option<&str>,
) -> Result<SnapResult, WeftonError> {
    let invalid = || {
        err(
            ErrorCode::InvalidInput,
            "Use browser act X,Y click or browser act X,Y drag X,Y.",
            "請用 browser act X,Y click 或 browser act X,Y drag X,Y。",
            "usage_error",
        )
    };
    let start = drag_delta(reference).ok_or_else(invalid)?;
    let end = match (action, value) {
        ("click", None) => start,
        ("drag", Some(dest)) => drag_delta(dest).ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let running = ensure_existing(data_dir, space, None)?;
    let mut page = connect(&running)?;
    let before = observe(&mut page)?;
    let points = serde_json::json!([start, end]);
    let script = format!(
        r#"() => {{
      const pts = {points}, clip = document.__weftonShot;
      if (clip) {{
        if (pts.some(([x,y]) => x < 0 || y < 0 || x >= Math.round(clip.width*clip.scale) ||
            y >= Math.round(clip.height*clip.scale))) return '';
        for (const p of pts) {{ p[0] /= clip.scale; p[1] /= clip.scale; }}
        const [a,b] = pts;
        if (Math.abs(a[0]-b[0]) >= innerWidth || Math.abs(a[1]-b[1]) >= innerHeight) return '';
        scrollTo(Math.floor((a[0]+b[0]-innerWidth)/2),Math.floor((a[1]+b[1]-innerHeight)/2));
        for (const p of pts) {{ p[0] -= scrollX; p[1] -= scrollY; }}
      }}
      if (pts.some(([x,y]) => !(x >= 0 && y >= 0 && x < innerWidth && y < innerHeight))) return '';
      const hit = document.elementFromPoint(...pts[0]);
      const handle = hit?.closest('.ui-slider')?.querySelector('.ui-slider-handle');
      if ('{action}' === 'drag' && handle && !hit.closest('.ui-slider-handle')) {{
        const r = handle.getBoundingClientRect(), p = [r.left+r.width/2,r.top+r.height/2];
        if (handle.contains(document.elementFromPoint(...p))) pts[0] = p;
      }}
      return JSON.stringify(pts.map(([x,y]) => {{
        const el = document.elementFromPoint(x,y);
        const role = el?.getAttribute('role') || el?.localName || 'nothing';
        const text = el?.getAttribute('aria-label') || el?.innerText || el?.id || '';
        return [x,y,(role+' '+text).trim().replace(/\s+/g,' ').slice(0,120).toWellFormed()];
      }}));
    }}"#
    );
    let raw = page.client.eval_fn_string(&page.session, &script)?;
    if raw.is_empty() {
        return Err(err(
            ErrorCode::InvalidInput,
            "That point is outside the page or the gesture does not fit on screen.",
            "座標超出頁面，或拖曳範圍超出畫面。",
            "outside_page",
        ));
    }
    let [(x, y, from), (a, b, to)]: [(f64, f64, String); 2] =
        serde_json::from_str(&raw).map_err(engine_err)?;
    let tail = value
        .map(|dest| format!(" → {dest} {to}"))
        .unwrap_or_default();
    let hit = format!("{reference} {from}{tail}");
    dispatch_mouse(&mut page, action, (x, y), (a, b))?;
    drop(page);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let mut result = snap(data_dir, space, None)?;
    result.change = Some(change(&before, &result.lines));
    result.preview = result.preview.map(|text| format!("{hit}\n{text}"));
    result.lines.insert(0, hit);
    Ok(result)
}

pub fn act(
    data_dir: &Path,
    space: &str,
    reference: &str,
    action: &str,
    value: Option<&str>,
) -> Result<SnapResult, WeftonError> {
    if reference.contains(',') {
        return act_point(data_dir, space, reference, action, value);
    }
    check_reference(reference)?;
    let running = ensure_existing(data_dir, space, None)?;
    let target = format!("document.__weftonRefs?.get('{reference}')");
    let before;
    {
        let mut page = connect(&running)?;
        let session = page.session.clone();
        let verify = format!("() => JSON.stringify({{found: !!{target}}})");
        let live = page.client.eval_fn_string(&session, &verify)?;
        if serde_json::from_str::<serde_json::Value>(&live).map_err(engine_err)?["found"] != true {
            return Err(stale_ref());
        }
        if let ("drag", Some((start, end))) = (action, value.and_then(|v| v.split_once(' '))) {
            drop(page);
            return act_point(data_dir, space, start, action, Some(end));
        }
        before = observe(&mut page)?;
        match action {
            "click" | "drag" => {
                mouse_action(&mut page, &target, action, value)?;
            }
            "fill" => {
                let text = value.unwrap_or_default();
                // Input.insertText replaces the field's selection. Selecting
                // the document leaves the caret at the end in Obscura.
                let ready = page.client.eval_string(
                    &session,
                    &format!(
                        r#"(() => {{
                            const el = {target};
                            if (!el || el.disabled || el.readOnly) return '';
                            // Obscura will even replace the submitted value of
                            // a checkbox if insertText is sent to it.
                            if (el.localName === 'input' && ['button', 'checkbox', 'file',
                                'hidden', 'image', 'radio', 'reset', 'submit'].includes(el.type)) return '';
                            el.focus();
                            if (el.localName === 'input' || el.localName === 'textarea') el.select();
                            else if (el.isContentEditable) document.execCommand('selectAll', false, null);
                            else return '';
                            return document.activeElement === el ? 'ready' : '';
                        }})()"#
                    ),
                )?;
                if ready != "ready" {
                    return Err(err(
                        ErrorCode::InvalidInput,
                        "The field cannot be filled. Choose an editable field.",
                        "無法填寫此欄位。請選擇可編輯的欄位。",
                        "usage_error",
                    ));
                }
                page.client.call(
                    "Input.insertText",
                    serde_json::json!({"text": text}),
                    Some(&session),
                )?;
            }
            "set" => {
                let number = value
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|n| n.is_finite());
                let result = page.client.eval_string(&session, &format!(
                    r#"(() => {{
                        const el = {target};
                        if (!el || el.localName !== 'input' || el.type !== 'range' || el.disabled || {number} === null) return '';
                        el.value = String({number});
                        el.dispatchEvent(new Event('input', {{bubbles:true}}));
                        if (el.isConnected) el.dispatchEvent(new Event('change', {{bubbles:true}}));
                        return 'ok';
                    }})()"#, number=serde_json::json!(number)))?;
                if result != "ok" {
                    return Err(err(
                        ErrorCode::InvalidInput,
                        "Use set with a range input and a number.",
                        "請對滑桿使用 set 和數字。",
                        "usage_error",
                    ));
                }
            }
            "select" => {
                let wanted =
                    serde_json::to_string(value.unwrap_or_default()).map_err(engine_err)?;
                page.client.eval_void(
                    &session,
                    &format!(
                        "(() => {{ const el = {target}; if (!el) return; el.value = {wanted}; el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', {{bubbles: true}})); }})()"
                    ),
                )?;
            }
            "press" => {
                let key = value.unwrap_or("Enter");
                // Key events go to the active element, which may still be
                // the field filled by the previous command.
                let focused = page.client.eval_string(
                    &session,
                    &format!(
                        r#"(() => {{
                            const el = {target};
                            if (!el || el.disabled || !el.focus) return '';
                            el.focus();
                            return document.activeElement === el ? 'ready' : '';
                        }})()"#
                    ),
                )?;
                if focused != "ready" {
                    return Err(err(
                        ErrorCode::InvalidInput,
                        "The control cannot receive a key press. Choose a focusable control.",
                        "此控制項無法接收按鍵。請選擇可取得焦點的控制項。",
                        "usage_error",
                    ));
                }
                let arrows = ["ArrowLeft", "ArrowUp", "ArrowRight", "ArrowDown"];
                let vk = arrows.iter().position(|&k| k == key).map(|i| 37 + i);
                for kind in ["keyDown", "keyUp"] {
                    page.client.call(
                        "Input.dispatchKeyEvent",
                        serde_json::json!({"type": kind, "key": key, "windowsVirtualKeyCode": vk, "code": vk.map(|_| key), "text": if key.len() == 1 { key } else { "" }}),
                        Some(&session),
                    )?;
                }
            }
            _ => {
                return Err(err(
                    ErrorCode::InvalidInput,
                    "The action is not supported.",
                    "不支援這個動作。",
                    "usage_error",
                ));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    let mut result = snap(data_dir, space, None)?;
    result.change = Some(change(&before, &result.lines));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_browser_drag_delta_is_a_bounded_pair() {
        assert_eq!(drag_delta("-21,40"), Some((-21.0, 40.0)));
        for invalid in ["5", "0,1,2", "32768,0", "-32769,0", "NaN,0"] {
            assert_eq!(drag_delta(invalid), None);
        }
    }
}
