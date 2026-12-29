mod presentation;
mod replay;

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable as _,
    ScrollHandle, Subscription, Task, Window,
};
use platinum_theorem::rustyweb::{
    HostSearchScope, ReplayRanking, ReplayResult, SearchError, SearchHit, SearchKind,
    SearchOperations, SearchPreview, SearchQuery, SearchRun,
};

use crate::controller::{ActiveSurface, DesktopController, SearchBinding};

const PAGE_SIZE: usize = 12;
const HISTORY_LIMIT: usize = 12;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scope {
    Host(HostSearchScope),
    Device,
}

impl Scope {
    const ALL: [Self; 4] = [
        Self::Host(HostSearchScope::Saved),
        Self::Host(HostSearchScope::Web),
        Self::Host(HostSearchScope::Both),
        Self::Device,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Host(HostSearchScope::Saved) => "Saved sources",
            Self::Host(HostSearchScope::Web) => "Web",
            Self::Host(HostSearchScope::Both) => "Both",
            Self::Device => "Device only",
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Facet {
    Kind(SearchKind),
    Domain(String),
}

impl Facet {
    fn includes(&self, hit: &SearchHit) -> bool {
        match self {
            Self::Kind(kind) => hit.kind() == *kind,
            Self::Domain(domain) => {
                hit.web_url()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .as_ref()
                    == Some(domain)
            }
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Kind(kind) => kind.label(),
            Self::Domain(domain) => domain,
        }
    }
}

struct Results {
    query: SearchQuery,
    operations: SearchOperations,
    run: SearchRun,
    ranking: Option<ReplayRanking>,
}

impl Results {
    fn hits(&self) -> &[SearchHit] {
        self.ranking
            .as_ref()
            .map_or(&self.run.hits, |ranking| &ranking.hits)
    }
}

enum OperationResult {
    Search(Results),
    Inspect(SearchRun),
    Replay(ReplayResult),
    Map(SearchRun),
}

enum Inspector {
    Pending(Option<String>),
    Ready { key: Option<String>, run: SearchRun },
    Failed(String),
    PendingProjection,
    MissingSource(Entity<InputState>),
    Projection(ReplayResult),
    Map(SearchRun),
}

struct SearchJob {
    request: tokio::task::AbortHandle,
    _observe: Task<()>,
}

impl Drop for SearchJob {
    fn drop(&mut self) {
        self.request.abort();
    }
}

/// Retained search surface. Only the selected connection and epoch can publish
/// rows. History and view state live in this window, without durable retention.
pub(crate) struct SearchView {
    controller: Entity<DesktopController>,
    input: Entity<InputState>,
    binding: Option<SearchBinding>,
    scope: Scope,
    history: VecDeque<(String, Scope)>,
    results: Option<Results>,
    preview: Option<SearchPreview>,
    job: Option<SearchJob>,
    error: Option<SearchError>,
    inspector: Option<Inspector>,
    facet: Option<Facet>,
    shown: usize,
    scroll: ScrollHandle,
    row_focus: BTreeMap<String, FocusHandle>,
    return_focus: Option<FocusHandle>,
    inspector_focus: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl SearchView {
    pub(crate) fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let binding = controller.read(cx).search_binding();
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search for a source or exact phrase…")
        });
        let submit = cx.subscribe_in(&input, window, |view, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.submit(cx);
            } else if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let connection = cx.observe_in(&controller, window, |view, controller, window, cx| {
            let controller = controller.read(cx);
            let current = controller.search_binding();
            if controller.active_surface != ActiveSurface::Search {
                view.job = None;
                view.preview = None;
                view.inspector = None;
                view.return_focus = None;
            }
            if view.binding != current {
                view.binding = current;
                view.history.clear();
                view.input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                view.clear_run();
            }
            cx.notify();
        });
        Self {
            controller,
            input,
            binding,
            scope: Scope::Host(HostSearchScope::Saved),
            history: VecDeque::new(),
            results: None,
            preview: None,
            job: None,
            error: None,
            inspector: None,
            facet: None,
            shown: PAGE_SIZE,
            scroll: ScrollHandle::new(),
            row_focus: BTreeMap::new(),
            return_focus: None,
            inspector_focus: cx.focus_handle(),
            _subscriptions: [submit, connection],
        }
    }

    pub(crate) fn focus_query(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn clear_run(&mut self) {
        self.job = None;
        self.results = None;
        self.preview = None;
        self.error = None;
        self.inspector = None;
        self.return_focus = None;
        self.reset_window();
        self.row_focus.clear();
    }

    fn reset_window(&mut self) {
        self.facet = None;
        self.shown = PAGE_SIZE;
        self.scroll.set_offset(Default::default());
    }

    fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if scope != self.scope {
            self.scope = scope;
            self.clear_run();
            cx.notify();
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Scope::Host(scope) = self.scope else {
            return;
        };
        let text = self.input.read(cx).value().to_string();
        if text.trim().is_empty() || self.job.is_some() {
            return;
        }
        self.start_query(SearchQuery::new(text, scope), cx);
    }

    fn start_query(&mut self, query: SearchQuery, cx: &mut Context<Self>) {
        let Some(binding) = self.binding.clone() else {
            return;
        };
        let Some(client) = self.controller.read(cx).search_client(&binding) else {
            return;
        };
        self.clear_run();
        let entry = (query.text().to_owned(), Scope::Host(query.scope()));
        self.history.retain(|previous| previous != &entry);
        self.history.push_front(entry);
        self.history.truncate(HISTORY_LIMIT);
        let identity = binding.identity.clone();
        let (preview_tx, preview_rx) = tokio::sync::watch::channel(None);
        self.start_job(
            binding,
            async move {
                let (operations, run) = client
                    .rustyweb_search_with_progress(&identity, &query, Some(preview_tx))
                    .await?;
                Ok(OperationResult::Search(Results {
                    query,
                    operations,
                    run,
                    ranking: None,
                }))
            },
            Some(preview_rx),
            cx,
        );
    }

    fn inspect(&mut self, key: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(results) = &self.results else { return };
        let Some(binding) = self.binding.clone() else {
            return;
        };
        if !results.operations.supports_inspect() || self.job.is_some() {
            return;
        }
        let Some(client) = self.controller.read(cx).search_client(&binding) else {
            return;
        };
        let run_id = results.run.run_id.clone();
        let identity = binding.identity.clone();
        let row_focus = self
            .inspector
            .is_none()
            .then(|| self.row_focus.get(key.as_ref()?).cloned())
            .flatten();
        self.open_projection(Inspector::Pending(key), window, cx);
        if row_focus.is_some() {
            self.return_focus = row_focus;
        }
        self.start_job(
            binding,
            async move {
                Ok(OperationResult::Inspect(
                    client.rustyweb_inspect(&identity, &run_id).await?,
                ))
            },
            None,
            cx,
        );
    }

    fn start_job(
        &mut self,
        binding: SearchBinding,
        work: impl Future<Output = Result<OperationResult, SearchError>> + Send + 'static,
        preview: Option<tokio::sync::watch::Receiver<Option<SearchPreview>>>,
        cx: &mut Context<Self>,
    ) {
        let mut task = self.controller.read(cx).runtime_handle().spawn(work);
        let request = task.abort_handle();
        let observe = cx.spawn(async move |view, cx| {
            let mut preview = preview;
            let outcome = loop {
                let Some(receiver) = &mut preview else {
                    break task.await;
                };
                tokio::select! {
                    biased;
                    outcome = &mut task => break outcome,
                    updated = receiver.changed() => {
                        if updated.is_err() {
                            preview = None;
                            continue;
                        }
                        let window = receiver.borrow_and_update().clone();
                        let _ = view.update(cx, |view, cx| {
                            if view.is_current(&binding, cx) {
                                view.preview = window;
                                cx.notify();
                            }
                        });
                    }
                }
            }
            .unwrap_or(Err(SearchError::Host));
            let _ = view.update(cx, |view, cx| {
                if view.is_current(&binding, cx) {
                    view.finish(outcome, cx);
                }
            });
        });
        self.job = Some(SearchJob {
            request,
            _observe: observe,
        });
        cx.notify();
    }

    fn is_current(&self, binding: &SearchBinding, cx: &App) -> bool {
        let controller = self.controller.read(cx);
        controller.active_surface == ActiveSurface::Search
            && controller.search_binding().as_ref() == Some(binding)
    }

    fn finish(&mut self, outcome: Result<OperationResult, SearchError>, cx: &mut Context<Self>) {
        self.job = None;
        self.preview = None;
        match outcome {
            Ok(OperationResult::Search(results)) => {
                self.row_focus = results
                    .run
                    .hits
                    .iter()
                    .map(|hit| (hit.resource_key.clone(), cx.focus_handle()))
                    .collect();
                self.results = Some(results);
            }
            Ok(OperationResult::Inspect(run)) => {
                if let Some(Inspector::Pending(key)) = self.inspector.take() {
                    self.inspector = Some(Inspector::Ready { key, run });
                }
            }
            Ok(OperationResult::Replay(ReplayResult::Ranking(ranking))) => {
                let new_focus = ranking
                    .hits
                    .iter()
                    .filter(|hit| !self.row_focus.contains_key(&hit.resource_key))
                    .map(|hit| (hit.resource_key.clone(), cx.focus_handle()))
                    .collect::<Vec<_>>();
                self.row_focus.extend(new_focus);
                if let Some(results) = &mut self.results {
                    results.ranking = Some(ranking);
                }
                self.reset_window();
            }
            Ok(OperationResult::Replay(ReplayResult::Refreshed(run))) => {
                self.row_focus = run
                    .hits
                    .iter()
                    .map(|hit| (hit.resource_key.clone(), cx.focus_handle()))
                    .collect();
                if let Some(results) = &mut self.results {
                    results.run = *run;
                    results.ranking = None;
                }
                self.reset_window();
            }
            Ok(OperationResult::Replay(projection)) => {
                self.inspector = Some(Inspector::Projection(projection));
            }
            Ok(OperationResult::Map(run)) => self.inspector = Some(Inspector::Map(run)),
            Err(error) if self.inspector.is_some() => {
                if matches!(
                    error,
                    SearchError::Access | SearchError::SourceExpired | SearchError::RunUnavailable
                ) {
                    self.results = None;
                    self.row_focus.clear();
                    self.return_focus = None;
                }
                self.inspector = Some(Inspector::Failed(error.to_string()));
            }
            Err(error) => {
                if matches!(
                    error,
                    SearchError::Access | SearchError::SourceExpired | SearchError::RunUnavailable
                ) {
                    self.clear_run();
                }
                self.error = Some(error);
            }
        }
        cx.notify();
    }

    pub(crate) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.inspector.is_none() {
            return false;
        }
        self.close_inspector(window, cx);
        true
    }

    fn close_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.job = None;
        self.inspector = None;
        if let Some(focus) = self.return_focus.take() {
            focus.focus(window, cx);
        } else {
            self.focus_query(window, cx);
        }
        cx.notify();
    }

    fn copy_source(hit: &SearchHit, cx: &mut App) {
        if let Some(url) = hit.web_url() {
            cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
        }
    }

    fn open_in_background(&self, hit: &SearchHit, cx: &App) {
        let Some(url) = hit.web_url() else { return };
        self.controller
            .read(cx)
            .runtime_handle()
            .spawn_blocking(move || {
                let _ = std::process::Command::new("/usr/bin/open")
                    .args(["-g", "--", url.as_str()])
                    .status();
            });
    }
}
