//! Hold the worker's ordinary command lock across the whole form. Never
//! replay successful steps when a later target disappears.
use super::*;
use crate::browser_session as session;
use serde_json::{Value, json};

enum Step<'a> {
    Open(&'a str),
    Act(&'a str, &'a str, Option<&'a str>),
    Snap,
}

fn step(cmd: &[String], first: bool, last: bool) -> Option<Step<'_>> {
    let mut words = cmd.iter().map(String::as_str).peekable();
    words.next_if_eq(&"browser");
    match words.collect::<Vec<_>>().as_slice() {
        ["open", url] if first && !url.starts_with('-') => Some(Step::Open(url)),
        ["snap"] if last => Some(Step::Snap),
        ["act", reference, verb, tail @ ..]
            if reference
                .strip_prefix('e')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                && matches!(
                    (*verb, tail.len()),
                    ("click", 0) | ("press", 0..=1) | ("fill" | "select", 1)
                ) =>
        {
            Some(Step::Act(reference, verb, tail.first().copied()))
        }
        _ => None,
    }
}

// Verify and act in one page evaluation. In particular never dispatch a
// mouse event to coordinates another element can occupy between calls.
fn action_script(reference: &str, action: &str, value: Option<&str>) -> String {
    let args = json!([reference, action, value]);
    format!(
        r#"() => {{
  {targets}
  const [ref, action, value] = {args};
  const el = document.__weftonRefs?.get(ref);
  const valid = () => visible(el);
  if (!el || !el.isConnected || (action !== 'click' && !valid())) return 'stale_ref';
  if (action === 'click') {{
    el.scrollIntoView({{block:'center'}});
    const p = clickablePoint(el);
    if (p.miss) return 'click_missed: ' + p.miss;
    activate(el,p);
  }} else if (action === 'press') {{
    el.focus();
    if (document.activeElement !== el || !valid()) return 'stale_ref';
    const key = value ?? 'Enter';
    const proceed = el.dispatchEvent(new KeyboardEvent('keydown', {{key, bubbles: true, cancelable: true}}));
    // The built-in engine leaves .type empty on a plain <button>.
    const button = el.localName === 'button' || (el.localName === 'input' && ['button', 'submit'].includes(el.type));
    if (proceed && button && (key === 'Enter' || key === ' ')) {{
      if (!valid()) return 'stale_ref';
      el.click();
    }}
    if (el.isConnected) el.dispatchEvent(new KeyboardEvent('keyup', {{key, bubbles: true}}));
  }} else {{
    if (action === 'fill') {{
      if (el.readOnly || !['input', 'textarea'].includes(el.localName) ||
          ['button','checkbox','file','hidden','image','radio','reset','submit'].includes(el.type)) return 'usage_error';
      el.focus();
      if (document.activeElement !== el || !valid()) return 'stale_ref';
    }} else if (el.localName !== 'select' || !Array.from(el.options).some(o => o.value === value && !o.disabled)) return 'usage_error';
    el.value = value;
    if (el.value !== value) return 'value_refused';
    el.dispatchEvent(new Event('input', {{bubbles:true}}));
    if (el.isConnected) el.dispatchEvent(new Event('change', {{bubbles:true}}));
  }}
  return 'ok';
}}"#,
        targets = session::TARGET_JS
    )
}

fn act(
    page: &mut session::PageSession,
    reference: &str,
    action: &str,
    value: Option<&str>,
) -> Result<String, WeftonError> {
    let script = action_script(reference, action, value);
    page.client.eval_fn_string(&page.session, &script)
}

pub(super) fn run(
    context: &GlobalContext,
    parsed: &Parsed,
    space: &str,
    sandbox: bool,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if parsed.words != ["-"] {
        return Err(usage("use browser batch -", "請用 browser batch -"));
    }
    let request = wefton_cli::cli_batch::parse_batch_stdin(false)?;
    let steps = request.ops.iter().enumerate().map(|(i, op)| {
        let n = op.line;
        step(&op.cmd, i == 0, i + 1 == request.ops.len())
            .filter(|_| op.expect.exit == 0)
            .map(|step| (n, step))
            .ok_or_else(|| usage(&format!("batch line {n}: use open first, act <ref> fill|select|press|click or snap last"), &format!("批次第 {n} 行：請先 open，再 act，最後 snap")))
    }).collect::<Result<Vec<_>, _>>()?;
    let root = &context.data_dir;
    let mut results = Vec::new();
    let mut failed = false;
    let mut active = None;
    let mut initial = None;
    let mut current = Vec::new();
    for (line, step) in steps {
        if failed {
            results.push(json!({"line":line, "skipped":true}));
            continue;
        }
        let mut delta = "nothing changed".to_owned();
        let result = match step {
            Step::Open(url) => {
                let opened = if sandbox {
                    session::open_in_sandbox(root, url)?
                } else {
                    let resolved = policy(context, parsed)?;
                    let scope = open_scope(context, &resolved);
                    session::open_url(root, space, None, url, resolved.mode, &scope)?
                };
                current = opened.lines;
                initial = Some(Vec::new());
                delta = session::change(&[], &current);
                "ok".to_owned()
            }
            Step::Act(reference, action, value) => {
                let page = match active.as_mut() {
                    Some(page) => page,
                    None => {
                        let running = session::ensure_existing(root, space, None)?;
                        active.insert(session::connect(&running)?)
                    }
                };
                if initial.is_none() {
                    current = session::observe(page)?;
                    initial = Some(current.clone());
                }
                let result = act(page, reference, action, value)?;
                if result == "ok" {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let next = session::observe(page)?;
                    delta = session::change(&current, &next);
                    current = next;
                }
                result
            }
            Step::Snap => "ok".to_owned(),
        };
        failed = result != "ok";
        results.push(if failed {
            let (reason, message) = result.split_once(": ").unwrap_or((&result, ""));
            let held = wefton_foundation::redact::held_value_registry();
            json!({"line":line, "ok":false, "reason":reason, "message":wefton_foundation::redact::scrub_secrets(message,&held)})
        } else {
            json!({"line":line, "ok":true, "change":delta})
        });
    }
    drop(active);
    let snap = session::snap(root, space, None)?;
    let mut body = snap_body(context, space, &snap)?;
    body["ok"] = json!(!failed);
    body["change"] = session::change(initial.as_deref().unwrap_or(&snap.lines), &snap.lines).into();
    body["results"] = Value::Array(results);
    write_json(out, &body)?;
    Ok(if failed {
        ExitCode::RuntimeFailure
    } else {
        ExitCode::Success
    })
}
