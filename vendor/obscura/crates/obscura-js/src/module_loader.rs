use std::cell::RefCell;
use std::collections::HashMap;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

use deno_core::error::ModuleLoaderError;
use deno_core::futures::future::{FutureExt, LocalBoxFuture, WeakShared};
use deno_core::ModuleLoadOptions;
use deno_core::ModuleLoadReferrer;
use deno_core::ModuleLoadResponse;
use deno_core::ModuleLoader;
use deno_core::ModuleSource;
use deno_core::ModuleSourceCode;
use deno_core::ModuleSpecifier;

use deno_error::JsErrorBox;

use crate::import_map::ImportMap;
use crate::ops::{ObscuraState, JsNetworkEvent, CachedNetworkResponseBody, StoredNetworkResponseBody, FetchNetworkGuard, record_network_completion};

/// Observable network activity for ES-module graphs.
///
/// deno_core keeps dynamic-import state inside its private module map. The
/// browser lifecycle still needs to distinguish a genuinely idle page from a
/// graph whose fetch future is being advanced in short event-loop slices. A
/// loader-owned counter provides that signal without treating unrelated
/// fetch/XHR analytics as render-blocking work.
#[derive(Debug, Default)]
pub(crate) struct ModuleLoadActivity {
    pending: std::sync::atomic::AtomicUsize,
    last_activity: std::sync::Mutex<Option<std::time::Instant>>,
}

impl ModuleLoadActivity {
    fn begin(self: &Arc<Self>) -> ModuleLoadGuard {
        self.pending
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self
            .last_activity
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(std::time::Instant::now());
        ModuleLoadGuard(self.clone())
    }

    pub(crate) fn is_pending_or_recent(&self, grace: std::time::Duration) -> bool {
        if self.pending.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            return true;
        }
        self.last_activity
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some_and(|last| last.elapsed() <= grace)
    }
}

struct ModuleLoadGuard(Arc<ModuleLoadActivity>);

impl Drop for ModuleLoadGuard {
    fn drop(&mut self) {
        let previous = self
            .0
            .pending
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        debug_assert!(previous > 0, "module load activity counter underflow");
        *self
            .0
            .last_activity
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(std::time::Instant::now());
    }
}

pub struct ObscuraModuleLoader {
    pub base_url: String,
    /// Proxy URL threaded through to every dynamic ES-module fetch (#139).
    /// `None` keeps the pre-#139 direct-connection behaviour for callers
    /// that haven't been updated.
    pub proxy_url: Option<String>,
    /// The owning page's network context. Production runtimes always install
    /// this so every module in a graph uses the same cookie jar, configured
    /// identity, redirect/security policy, interception, and callbacks as the
    /// entry module. Directly-constructed standalone loaders remain supported.
    page_state: Option<Weak<RefCell<ObscuraState>>>,
    /// Directly-constructed loaders still use Obscura's network policy and
    /// connection pool; they simply have an isolated cookie jar.
    standalone_client: Option<Arc<obscura_net::ObscuraHttpClient>>,
    import_map: Rc<RefCell<ImportMap>>,
    activity: Arc<ModuleLoadActivity>,
    /// Canonical and requested specifiers fetched into deno_core's module map.
    /// The runtime uses a cursor into this append-only list to associate a
    /// prepared root with the dependencies that its successful evaluation also
    /// evaluates.
    loaded_specifiers: Rc<RefCell<Vec<String>>>,
    /// The document the file policy checks loads against when the base
    /// URL says nothing about its rights (a `data:` document): the
    /// maker's URL, mirrored from the page state so the gate never
    /// borrows (wefton patch 07).
    policy_document_url: RefCell<Option<String>>,
    /// Module fetches that some graph load still awaits, keyed by request URL.
    /// deno_core runs each `import()` and module script as its own graph load
    /// and only dedups a module once it is registered, so concurrent graphs
    /// that share a dependency would each fetch it. A browser module map has a
    /// "fetching" state that makes later requests wait for the first one.
    /// Entries are weak: the waiting loads own the fetch, so a fetch whose
    /// loads were all cancelled is dropped (and reported as failed) as before.
    /// Every waiting load hands the source to deno_core, which registers the
    /// module before polling anything else, so once the last one has taken it
    /// later loads find the module in deno_core's map. A failed fetch is not
    /// cached: a later request fetches it again.
    inflight: RefCell<InflightModules>,
}

/// A fetched module body, cheap to clone into each waiting graph load.
#[derive(Clone)]
struct FetchedModule {
    found: ModuleSpecifier,
    code: Arc<str>,
}

type ModuleFetch = LocalBoxFuture<'static, Result<FetchedModule, String>>;

#[derive(Default)]
struct InflightModules {
    fetches: HashMap<String, WeakShared<ModuleFetch>>,
    cleanup_at: usize,
}

impl ObscuraModuleLoader {
    pub fn new(base_url: &str) -> Self {
        Self::with_proxy(base_url, None)
    }

    pub fn with_proxy(base_url: &str, proxy_url: Option<String>) -> Self {
        let import_map = Rc::new(RefCell::new(ImportMap::default()));
        Self::with_proxy_and_import_map(base_url, proxy_url, import_map)
    }

    fn with_proxy_and_import_map(
        base_url: &str,
        proxy_url: Option<String>,
        import_map: Rc<RefCell<ImportMap>>,
    ) -> Self {
        let standalone_client = Arc::new(obscura_net::ObscuraHttpClient::with_options(
            Arc::new(obscura_net::CookieJar::new()),
            proxy_url.as_deref(),
        ));
        ObscuraModuleLoader {
            base_url: base_url.to_string(),
            proxy_url,
            page_state: None,
            standalone_client: Some(standalone_client),
            import_map,
            activity: Arc::new(ModuleLoadActivity::default()),
            loaded_specifiers: Rc::new(RefCell::new(Vec::new())),
            policy_document_url: RefCell::new(None),
            inflight: RefCell::new(InflightModules::default()),
        }
    }

    pub(crate) fn with_page_state(
        base_url: &str,
        proxy_url: Option<String>,
        page_state: &Rc<RefCell<ObscuraState>>,
        import_map: Rc<RefCell<ImportMap>>,
    ) -> Self {
        ObscuraModuleLoader {
            base_url: base_url.to_string(),
            proxy_url,
            page_state: Some(Rc::downgrade(page_state)),
            standalone_client: None,
            import_map,
            activity: Arc::new(ModuleLoadActivity::default()),
            loaded_specifiers: Rc::new(RefCell::new(Vec::new())),
            policy_document_url: RefCell::new(None),
            inflight: RefCell::new(InflightModules::default()),
        }
    }

    pub(crate) fn activity(&self) -> Arc<ModuleLoadActivity> {
        self.activity.clone()
    }

    /// Mirror the document the file policy checks loads against (see the
    /// field): the runtime sets it next to the page state, because the
    /// gate runs while the state may be borrowed.
    pub(crate) fn set_policy_document_url(&self, maker: Option<String>) {
        *self.policy_document_url.borrow_mut() = maker;
    }

    pub(crate) fn loaded_specifiers(&self) -> Rc<RefCell<Vec<String>>> {
        self.loaded_specifiers.clone()
    }

    /// The page's network context for a new module fetch.
    fn page_network(&self) -> PageNetwork {
        match self.page_state.as_ref() {
            Some(weak) => (|| {
                let state = weak
                    .upgrade()
                    .ok_or_else(|| "Module loader page state was dropped".to_string())?;
                let state = state
                    .try_borrow()
                    .map_err(|_| "Module loader page state is already borrowed".to_string())?;
                let client = state
                    .http_client
                    .clone()
                    .ok_or_else(|| "No http_client wired to module loader".to_string())?;
                // Fork: in stealth mode an ES module must be fetched over the
                // same transport as the document. Upstream sends it through the
                // plain reqwest client, so a `type="module"` script arrives with
                // a different TLS fingerprint and none of the browser identity
                // headers, while the HTML that referenced it came over wreq.
                // That cross-transport mismatch is trivially detectable.
                #[cfg(feature = "stealth")]
                let stealth = state.stealth_client.clone();
                #[cfg(not(feature = "stealth"))]
                let stealth: Option<std::sync::Arc<()>> = None;
                Ok((client, stealth, state.callbacks.clone()))
            })(),
            None => self
                .standalone_client
                .clone()
                .map(|client| {
                    #[cfg(feature = "stealth")]
                    let stealth = None;
                    #[cfg(not(feature = "stealth"))]
                    let stealth: Option<std::sync::Arc<()>> = None;
                    (client, stealth, None)
                })
                .ok_or_else(|| "No network context wired to module loader".to_string()),
        }
    }
}

fn io_err(msg: String) -> ModuleLoaderError {
    JsErrorBox::from_err(std::io::Error::new(std::io::ErrorKind::Other, msg))
}

impl ModuleLoader for ObscuraModuleLoader {
    fn resolve(
        &self,
        specifier: &str,
        referrer: &str,
        _kind: deno_core::ResolutionKind,
    ) -> Result<ModuleSpecifier, ModuleLoaderError> {
        // deno_core represents the root passed to load_side_es_module with a
        // synthetic "." referrer. A browser resolves <script type=module src>
        // as a resource URL before it starts a graph; the document import map
        // must not remap that root URL.
        if referrer == "." {
            return deno_core::resolve_import(specifier, &self.base_url)
                .map_err(|error| io_err(error.to_string()));
        }

        // `import()` from a classic script without a script
        // URL (eval, CDP evaluate, a legacy caller) arrives with an empty
        // or `undefined` referrer: resolve against the document, never fail
        // on the referrer itself. Classic scripts with a URL carry it as
        // their script origin, so a child frame imports relative to
        // itself; anything else unparseable falls back the same way.
        let base = if referrer.is_empty()
            || referrer.starts_with('<')
            || referrer == "about:blank"
            || referrer == "undefined"
        {
            &self.base_url
        } else {
            referrer
        };

        let base = ModuleSpecifier::parse(base)
            .or_else(|_| ModuleSpecifier::parse(&self.base_url))
            .unwrap_or_else(|_| {
                ModuleSpecifier::parse("http://localhost/")
                    .expect("the dummy base parses")
            });
        self.import_map
            .try_borrow_mut()
            .map_err(|_| io_err("Import map is already borrowed".to_string()))?
            .resolve(specifier, &base)
            .map_err(io_err)
    }

    fn load(
        &self,
        module_specifier: &ModuleSpecifier,
        maybe_referrer: Option<&ModuleLoadReferrer>,
        options: ModuleLoadOptions,
    ) -> ModuleLoadResponse {
        let url = module_specifier.to_string();
        // A page never reads a file through its module loader (wefton patch
        // 07): a `file:` module loads only through
        // the one rule — the top document a local page in the
        // work folder, the address named by the page's own text or by a
        // `file:` module's text, no redirect, and `.js`/`.mjs`/`.cjs` —
        // and JavaScript only: JSON, text, bytes or any other module type
        // of a `file:` target is refused for every document, even a local
        // page, because it hands the bytes to the script. A dynamic
        // `import()` of a local file counts as inserted while the page
        // runs and is refused with the one sentence; only
        // static imports load below. Type refusals name the file the page
        // itself chose plus the fixed reason; the policy refusal names no
        // path: the page reads this error.
        let document = self
            .policy_document_url
            .borrow()
            .clone()
            .unwrap_or_else(|| self.base_url.clone());
        // Who names this address: no referrer (or the synthetic root ".")
        // is the page's own text — a `<script type=module src>` or an
        // inline module's root edge, so the importer is the page
        // itself; anything else is the importing module's text. The
        // loader is page-scoped (frames run no modules), so the
        // loading document is the top document itself. Always filled
        // A caller that does not know it is refused.
        let importer = maybe_referrer
            .map(|referrer| referrer.specifier.to_string())
            .filter(|specifier| !specifier.is_empty() && specifier != ".")
            .unwrap_or_else(|| self.base_url.clone());
        let file_target = module_specifier.scheme() == "file";
        let non_javascript =
            options.requested_module_type != deno_core::RequestedModuleType::None;
        // The one rule judges the named address below — the
        // top document a local page, the importer the page itself or a
        // local module (an importer from http(s), data: or blob: is
        // refused: a CDN module's text is not the page's own text), no
        // redirect, and `.js`/`.mjs`/`.cjs`. Anything else keeps loading
        // as before; non-`file:` targets pass through.
        let refusal = if file_target && non_javascript {
            Some(obscura_net::file_policy::refused_as(
                &url,
                "a module",
                "only JavaScript modules load from files",
            ))
        } else if file_target && options.is_dynamic_import {
            // A dynamic `import()` of a local file counts as
            // inserted while the page runs, like an inserted `<script
            // src>` — refused with the one sentence, even the page's own
            // files. Static imports in the page's own module text keep
            // loading below. (deno marks every edge under a dynamic root
            // dynamic, so a dynamic graph pulls in no local file either.)
            Some(obscura_net::file_policy::DYN_FILE_LOAD_REFUSED.to_string())
        } else if !obscura_net::file_policy::top_page_static_file_load_allowed(
            &self.base_url,
            &self.base_url,
            &importer,
            &url,
            false,
            obscura_net::file_policy::FileLoadKind::Module,
        ) {
            Some(obscura_net::file_policy::FILE_LOAD_REFUSED.to_string())
        } else {
            None
        };
        if let Some(refusal) = refusal {
            return ModuleLoadResponse::Async(Pin::from(Box::new(async move {
                Err::<ModuleSource, _>(io_err(refusal))
            })));
        }
        // Module-graph CORS and same-origin credentials are relative to the
        // owning document, not to the importing module. The importer remains
        // the HTTP referrer for a dependency; keeping these URLs distinct
        // prevents a cross-origin parent module from gaining CDN cookies when
        // it imports a sibling on that CDN. The owning document is the
        // effective one (a `data:` document's maker): the net layer checks
        // the same policy again on the request, and it must see the same
        // document the gate above saw (wefton patch 07).
        let document_url = ModuleSpecifier::parse(&document)
            .unwrap_or_else(|_| module_specifier.clone());
        let referrer = maybe_referrer
            .map(|referrer| referrer.specifier.clone())
            .unwrap_or_else(|| document_url.clone());
        let proxy_configured = self.proxy_url.is_some();
        let activity = self.activity.clone();
        let loaded_specifiers = self.loaded_specifiers.clone();
        loaded_specifiers.borrow_mut().push(url.clone());
        // Register before returning the future. The lifecycle can inspect the
        // runtime between deno_core accepting the load and first polling it.
        // Keeping the guard inside the future makes cancellation/navigation
        // decrement the count through Drop as well as success and failure.
        let is_dyn_import = options.is_dynamic_import;
        let activity_guard = is_dyn_import.then(|| activity.begin());
        let page_state = self.page_state.clone();

        let requested_specifier = module_specifier.clone();
        let fetch = {
            let mut inflight = self.inflight.borrow_mut();
            // Sweeping on every load makes wide, pending module graphs quadratic.
            if inflight.fetches.len() >= inflight.cleanup_at {
                inflight.fetches.retain(|_, fetch| fetch.upgrade().is_some());
                let cleanup_at = inflight.fetches.len().saturating_mul(2).max(32);
                inflight.fetches.shrink_to(cleanup_at);
                inflight.cleanup_at = cleanup_at;
            }
            match inflight.fetches.get(&url).and_then(WeakShared::upgrade) {
                Some(fetch) => fetch,
                None => {
                    let page_network = self.page_network();
                    let fetch = fetch_module(
                        url.clone(), proxy_configured, document_url, referrer, page_state.clone(), page_network,
                    )
                    .map(|result| result.map_err(|error| error.to_string()))
                    .boxed_local()
                    .shared();
                    if let Some(weak) = fetch.downgrade() {
                        inflight.fetches.insert(url, weak);
                    }
                    fetch
                }
            }
        };

        ModuleLoadResponse::Async(Pin::from(Box::new(async move {
            // deno_core propagates `is_dynamic_import` to every dependency edge in
            // the recursive graph, so this excludes parser-discovered/static
            // graphs without losing descendant fetches of a lazy graph.
            let _activity_guard = activity_guard;
            let fetched = fetch.await.map_err(io_err)?;
            // Include dependencies and dynamic imports, after a successful
            // fetch and before V8 gets the module.
            if let Some(page) = page_state.and_then(|weak| weak.upgrade()) {
                page.borrow_mut().note_script_source(fetched.found.as_str());
            }
            if fetched.found.as_str() != requested_specifier.as_str() {
                loaded_specifiers.borrow_mut().push(fetched.found.to_string());
            }
            Ok(ModuleSource::new_with_redirect(
                deno_core::ModuleType::JavaScript,
                ModuleSourceCode::String(fetched.code.into()),
                &requested_specifier,
                &fetched.found,
                None,
            ))
        })))
    }
}

#[cfg(feature = "stealth")]
type StealthClient = Option<Arc<obscura_net::StealthHttpClient>>;
#[cfg(not(feature = "stealth"))]
type StealthClient = Option<Arc<()>>;

type PageNetwork = Result<
    (
        Arc<obscura_net::ObscuraHttpClient>,
        StealthClient,
        Option<Arc<obscura_net::CallbackRegistry>>,
    ),
    String,
>;

async fn fetch_module(
    url: String,
    proxy_configured: bool,
    document_url: ModuleSpecifier,
    referrer: ModuleSpecifier,
    page_state: Option<Weak<RefCell<ObscuraState>>>,
    page_network: PageNetwork,
) -> Result<FetchedModule, ModuleLoaderError> {
    tracing::debug!(
        "Loading ES module: {} (proxy configured: {})",
        url,
        proxy_configured
    );

    let requested = ModuleSpecifier::parse(&url)
        .map_err(|e| io_err(format!("Invalid module URL {}: {}", url, e)))?;
    // The page reads module failures: for a file: target they never carry
    // the path (wefton patch 07) — except a type refusal,
    // which names only the file the page itself chose plus fixed text.
    let hide_url = requested.scheme() == "file";
    let load_error = |message: String| {
        io_err(if hide_url {
            "file module load failed".to_string()
        } else {
            message
        })
    };
    // A fetch failure that is already a type-refusal sentence passes
    // through unwrapped, even for a file: target.
    let fetch_error = |error: obscura_net::ObscuraNetError| {
        if let obscura_net::ObscuraNetError::Network(inner) = &error {
            if obscura_net::file_policy::is_type_refusal(inner) {
                return io_err(inner.clone());
            }
        }
        load_error(format!("Failed to fetch module {url}: {error}"))
    };
    static NEXT_MODULE_REQUEST_ID: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(1);
    let request_id = format!("module-{}", NEXT_MODULE_REQUEST_ID.fetch_add(
        1, std::sync::atomic::Ordering::Relaxed,
    ));
    // Keep failed and cancelled graph fetches visible to the
    // same Network listeners as ordinary fetch/XHR failures.
    let mut network_guard = page_state.as_ref().map(|state| FetchNetworkGuard {
        state: state.clone(), cancel: None,
        event: Some(JsNetworkEvent {
            request_id: request_id.clone(), intercepted: false,
            url: url.clone(), method: "GET".to_string(),
            resource_type: "Script".to_string(), status: 0,
            response_headers: Default::default(), body_size: 0,
            timestamp: 0.0, error_text: None,
        }),
    });
    let is_data = requested.scheme() == "data";
    let resp = if is_data {
        let data = data_url::DataUrl::process(&url)
            .map_err(|error| io_err(format!("Invalid module data URL: {error}")))?;
        let content_type = data.mime_type().to_string();
        let max_body_bytes = obscura_net::ResourceRequest::module_script(
            &document_url, &referrer,
        ).max_response_bytes;
        let mut body = Vec::new();
        data.decode(|bytes| {
            if bytes.len() > max_body_bytes.saturating_sub(body.len()) {
                return Err("maximum module body size exceeded");
            }
            body.extend_from_slice(bytes);
            Ok(())
        })
            .map_err(|error| io_err(format!("Invalid module data encoding: {error}")))?;
        obscura_net::Response {
            url: requested.clone(), status: 200,
            headers: HashMap::from([("content-type".to_string(), content_type)]),
            body, redirected_from: Vec::new(),
        }
    } else {
        let (client, stealth, callbacks) = page_network.map_err(io_err)?;
        let request =
            obscura_net::ResourceRequest::module_script(&document_url, &referrer);
        #[cfg(feature = "stealth")]
        let response = match stealth {
            Some(stealth) => stealth
                .fetch_resource_with_callbacks(
                    &requested,
                    request,
                    callbacks.as_deref(),
                )
                .await,
            None => {
                client
                    .fetch_resource_with_callbacks(
                        &requested,
                        request,
                        callbacks.as_deref(),
                    )
                    .await
            }
        }
        .map_err(fetch_error)?;
        #[cfg(not(feature = "stealth"))]
        let response = {
            let _ = &stealth;
            client
                .fetch_resource_with_callbacks(
                    &requested,
                    request,
                    callbacks.as_deref(),
                )
                .await
                .map_err(fetch_error)?
        };
        response
    };
    // A response (including the blocked-tracker sentinel) is
    // not a transport failure, even if evaluation later fails.
    if let Some(guard) = &mut network_guard { guard.event = None; }
    // A module response belongs to the owning page regardless
    // of whether graph preparation or evaluation later fails.
    // Status 0 is the transport's blocked-tracker sentinel.
    if resp.status != 0 {
        if let Some(state) = page_state.as_ref().and_then(Weak::upgrade) {
            let mut state = state.try_borrow_mut().map_err(|_| {
                io_err("Module loader page state is already borrowed".to_string())
            })?;
            record_network_completion(&mut state, JsNetworkEvent {
                request_id, intercepted: false,
                url: resp.url.to_string(), method: "GET".to_string(),
                resource_type: "Script".to_string(), status: resp.status,
                response_headers: resp.headers.clone(), body_size: resp.body.len(),
                timestamp: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default().as_secs_f64(),
                error_text: None,
            }, |_| CachedNetworkResponseBody::Encoded(match std::str::from_utf8(&resp.body) {
                Ok(body) => StoredNetworkResponseBody {
                    body: body.to_string(), base64_encoded: false,
                },
                Err(_) => StoredNetworkResponseBody {
                    body: BASE64.encode(&resp.body), base64_encoded: true,
                },
            }));
        }
    }
    if !(200..=299).contains(&resp.status) {
        return Err(load_error(format!(
            "Module {} returned HTTP {}",
            url, resp.status
        )));
    }
    let found = ModuleSpecifier::parse(resp.url.as_str()).map_err(|e| {
        load_error(format!("Invalid final module URL {}: {}", resp.url, e))
    })?;
    let code = if is_data {
        let mime = resp.content_type().unwrap_or("").split(';').next().unwrap_or("");
        // Module scripts require a JavaScript MIME type and always decode as UTF-8.
        if !matches!(mime,
            "application/ecmascript" | "application/javascript"
            | "application/x-ecmascript" | "application/x-javascript"
            | "text/ecmascript" | "text/javascript" | "text/javascript1.0"
            | "text/javascript1.1" | "text/javascript1.2" | "text/javascript1.3"
            | "text/javascript1.4" | "text/javascript1.5" | "text/jscript"
            | "text/livescript" | "text/x-ecmascript" | "text/x-javascript"
        ) {
            return Err(io_err(format!("Module data URL has non-JavaScript MIME type {mime}")));
        }
        let source = resp.body.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&resp.body);
        String::from_utf8_lossy(source).into_owned()
    } else {
        obscura_net::decode_non_html(&resp.body, resp.content_type())
    };
    Ok(FetchedModule { found, code: Arc::from(code) })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Wefton patch 07: a web document never
    // loads a file: module (the refusal leaves no trace in the loader).
    // A file: document in the work folder loads JavaScript below the
    // work folder only through static imports in its own module text
    // (a dynamic `import()` of a file: target counts as
    // inserted while the page runs and is refused with the one
    // sentence), and no JSON/text/bytes module of a file: target. The
    // futures are never polled, so no fetch runs; the page-visible
    // refusal text is covered by the engine integration tests.
    #[test]
    fn module_load_checks_file_targets_against_the_document() {
        let dynamic = || ModuleLoadOptions {
            is_dynamic_import: true,
            is_synchronous: false,
            requested_module_type: deno_core::RequestedModuleType::None,
        };
        let statik = || ModuleLoadOptions {
            is_dynamic_import: false,
            is_synchronous: false,
            requested_module_type: deno_core::RequestedModuleType::None,
        };
        let typed = |kind| ModuleLoadOptions {
            is_dynamic_import: false,
            is_synchronous: false,
            requested_module_type: kind,
        };
        let root = obscura_net::file_policy::work_folder();
        let inside = ModuleSpecifier::parse(
            url::Url::from_file_path(root.join("lib.mjs"))
                .unwrap()
                .as_str(),
        )
        .unwrap();
        let web = ObscuraModuleLoader::new("http://example.test/page");
        let _ = web.load(&inside, None, dynamic());
        assert!(
            web.loaded_specifiers.borrow().is_empty(),
            "a refused file: load leaves no trace"
        );
        let document = url::Url::from_file_path(root.join("page.html"))
            .unwrap()
            .to_string();
        let file = ObscuraModuleLoader::new(&document);
        let _ = file.load(&inside, None, dynamic());
        assert!(
            file.loaded_specifiers.borrow().is_empty(),
            "a dynamic import() of a local file is refused, even the page's own"
        );
        let _ = file.load(&inside, None, statik());
        assert_eq!(
            file.loaded_specifiers.borrow().as_slice(),
            [inside.to_string()],
            "a work-folder document static-imports its work folder"
        );
        let mut outside = url::Url::from_file_path(root.join("placeholder")).unwrap();
        outside
            .path_segments_mut()
            .unwrap()
            .pop()
            .pop()
            .push("file-policy-outside")
            .push("lib.mjs");
        let outside = ModuleSpecifier::parse(outside.as_str()).unwrap();
        let _ = file.load(&outside, None, statik());
        assert_eq!(
            file.loaded_specifiers.borrow().len(),
            1,
            "outside the work folder stays refused"
        );
        for kind in [
            deno_core::RequestedModuleType::Json,
            deno_core::RequestedModuleType::Text,
            deno_core::RequestedModuleType::Bytes,
        ] {
            let _ = file.load(&inside, None, typed(kind.clone()));
        }
        assert_eq!(
            file.loaded_specifiers.borrow().len(),
            1,
            "a file: target loads as JavaScript only"
        );
        // A module ends in `.js`, `.mjs` or `.cjs`, even
        // below the work folder; anything else leaves no trace either.
        for name in ["data.env", "note.txt", "style.css", "lib"] {
            let mistyped = ModuleSpecifier::parse(
                url::Url::from_file_path(root.join(name)).unwrap().as_str(),
            )
            .unwrap();
            let _ = file.load(&mistyped, None, statik());
        }
        assert_eq!(
            file.loaded_specifiers.borrow().len(),
            1,
            "a mistyped file never loads as a module"
        );
        // A static import names a `file:` module only from
        // the page's own text or from a module whose own address is
        // `file:` — an importer from http(s), data: or blob: is refused.
        let referrer = |specifier: &str| ModuleLoadReferrer {
            specifier: ModuleSpecifier::parse(specifier).unwrap(),
            line_number: 1,
            column_number: 1,
        };
        let chain = ModuleSpecifier::parse(
            url::Url::from_file_path(root.join("chain.mjs"))
                .unwrap()
                .as_str(),
        )
        .unwrap();
        let from_file = referrer(inside.as_str());
        let _ = file.load(&chain, Some(&from_file), statik());
        assert_eq!(
            file.loaded_specifiers.borrow().len(),
            2,
            "a file: module statically imports a file: module"
        );
        for importer in [
            "http://example.test/mod.mjs",
            "https://example.test/mod.mjs",
            "data:text/javascript,exportconstx=1",
            "blob:http://example.test/uuid",
        ] {
            let from_web = referrer(importer);
            let _ = file.load(&chain, Some(&from_web), statik());
        }
        assert_eq!(
            file.loaded_specifiers.borrow().len(),
            2,
            "an importer from http(s), data: or blob: loads no file"
        );
    }

    // `import()` without a script URL resolves against the
    // document instead of failing on the referrer itself.
    #[test]
    fn module_resolve_treats_undefined_referrer_as_the_document() {
        use deno_core::ResolutionKind;
        let loader = ObscuraModuleLoader::new("http://example.test/dir/page");
        for referrer in ["", "undefined", "about:blank"] {
            let resolved = loader
                .resolve("./sibling.mjs", referrer, ResolutionKind::DynamicImport)
                .expect("the document is the fallback base");
            assert_eq!(resolved.as_str(), "http://example.test/dir/sibling.mjs");
        }
    }

    #[test]
    fn inflight_registry_stays_bounded_and_reuses_live_fetches() {
        let loader = ObscuraModuleLoader::new("https://module-cache.test/");
        let queue = |path: &str| {
            let url = ModuleSpecifier::parse(&format!("https://module-cache.test/{path}")).unwrap();
            loader.load(&url, None, ModuleLoadOptions {
                is_dynamic_import: true,
                is_synchronous: false,
                requested_module_type: deno_core::RequestedModuleType::None,
            })
        };
        // Keep the network futures unpolled, as happens when a wide graph
        // queues its dependencies before the event loop can advance them.
        let live = (0..128).map(|index| queue(&format!("live-{index}.js"))).collect::<Vec<_>>();
        let first_url = "https://module-cache.test/live-0.js";
        let first = loader.inflight.borrow().fetches[first_url].upgrade().unwrap();

        for index in 0..2048 {
            drop(queue(&format!("canceled-{index}.js")));
        }
        let repeated = queue("live-0.js");
        {
            let inflight = loader.inflight.borrow();
            let again = inflight.fetches[first_url].upgrade().unwrap();
            assert!(first.ptr_eq(&again), "cleanup must preserve a live shared fetch");
            assert!(inflight.fetches.len() <= 2 * live.len() + 32, "canceled loads must not grow the registry indefinitely");
        }
        assert_eq!(loader.activity.pending.load(std::sync::atomic::Ordering::Relaxed), live.len() + 1);

        drop(first);
        drop(repeated);
        drop(live);
        for index in 0..2048 {
            drop(queue(&format!("later-{index}.js")));
        }
        let inflight = loader.inflight.borrow();
        assert!(inflight.fetches.len() <= 64, "an idle registry must return to a small batch");
        assert!(inflight.fetches.capacity() <= 128, "later sweeps must not scan a large stale table");
        assert!(inflight.fetches.values().all(|fetch| fetch.upgrade().is_none()), "registry entries must not keep canceled fetches alive");
        assert_eq!(loader.activity.pending.load(std::sync::atomic::Ordering::Relaxed), 0);
    }
}
