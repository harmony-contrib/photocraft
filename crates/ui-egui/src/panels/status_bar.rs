use craft::behavior::CanvasView;
use craft::behavior::canvas::ZoomScheme;
use craft::behavior::kurbo::Size;
use craft::theme::variant::Tone;
use craft::ui::bars::{Bar, BarKind, StatusItem, StatusMessage, StatusProgress, StatusReadout, StatusValues};
use craft::ui::canvas::{ViewCommands, ViewTarget};
use craft::ui::contract::{Bind, MemoProps, MemoView, Outbox, PaneEdge, Props as _, ShellPane, ShowContainer as _};
use craft::ui::layout_components::Row;
use craft::ui::runtime::commands::CommandRef;
use craft::ui::runtime::env::{BodyMode, Env, Label, ShellEntry};
use craft::ui::shell::{ShellRegion, ShellWords};
use craft::ui::text::InvalidZoom;

use super::{PhotocraftApp, chrome_ui};

// ----------------------------------------------------------------------------- status bar

/// A task's progress as the bar's trailing group shows it: its name, how much is done (`None` while it has reported
/// nothing), the cancel button's label, and why it can't be cancelled.
#[derive(Clone, Debug, PartialEq, MemoProps)]
pub(crate) struct Progress {
    pub label: String,
    pub fraction: Option<f32>,
    pub cancel: Option<String>,
    pub refused: Option<String>,
}

impl Progress {
    fn widget(&self) -> StatusProgress {
        let mut progress = StatusProgress::new(self.label.clone(), self.fraction);
        if let Some(cancel) = &self.cancel {
            progress = progress.cancel(cancel.clone());
        }
        if let Some(refused) = &self.refused {
            progress = progress.cancel_refused(refused.clone());
        }
        progress
    }
}

/// Every input of the status bar's body: the readout and the status message.
#[derive(MemoProps)]
struct StatusProps<'a> {
    values: StatusValues,
    item: StatusItem,
    document: Option<Size>,
    /// The zoom of the active document's main canvas as its last pass showed it, the one view field the readout shows
    /// (a pan leaves it as it is); a document not yet shown has no readout.
    zoom: Option<f64>,
    /// The Pro bar's word for a fitted view: "Fit" when the active canvas shows the document fitted, else `None` (the
    /// bar shows the percentage). Classic keeps the percentage even when fitted.
    fit: Option<StatusMessage>,
    message: Option<StatusMessage>,
    out: Outbox<'a, StatusEvent>,
}

/// Every input of the status bar's trailing group: the render-path note, the background redraw and the job.
#[derive(MemoProps)]
struct TrailingProps<'a> {
    render_path: Option<StatusMessage>,
    redraw: Option<Progress>,
    job: Option<Progress>,
    out: Outbox<'a, StatusEvent>,
}

/// What a run of the status bar reports.
enum StatusEvent {
    /// The readout's item was picked.
    Item(StatusItem),
    /// The zoom field set the zoom, about the view's centre.
    Zoom(f64),
    /// The zoom field cut an entry to its range.
    InvalidZoom(InvalidZoom),
    /// The job's Cancel was clicked.
    CancelJob,
}

/// Retain the shell status slot when an arrangement shows multiple docked document groups.
pub(crate) fn uses_shell_slot(app: &PhotocraftApp) -> bool {
    let windows = &app.ui.document_windows;
    let count = windows.docked.len();
    count >= 2 && windows.arrangement.is_some_and(|layout| layout.group_count(count).is_some())
}

/// Lay out the single status bar at the bottom of the dock's document area.
pub(crate) fn document_area_status(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let env = Env::of(ui);
    let normal_body = env.get::<ShellEntry>().0.is_some_and(|shell| shell.body_mode() == BodyMode::Normal);
    if !normal_body || !app.ui.panels.status_bar || app.home_screen_up() || uses_shell_slot(app) {
        return;
    }
    let label = env.words::<ShellWords>().status.clone();
    let version = super::region_versions::status_bar(app);
    // Reserve the bottom pane every pass, even when its chrome and controls replay.
    egui::Panel::bottom(ui.scope_id().with(("document_status", ui.is_sizing_pass())))
        .frame(egui::Frame::NONE)
        .resizable(false)
        .show_separator_line(false)
        .exact_size(env.tokens.size.bar.status)
        .show(ui, |ui| {
            let props = StatusRegion { version, rect: ui.max_rect(), label, app };
            let _ = MemoView::new("document_status", props, status_region).show(ui);
        });
}

/// The document status pane, versioned like an AppShell status slot and replayable independently of the canvas.
#[derive(MemoProps)]
struct StatusRegion<'a> {
    version: u64,
    rect: egui::Rect,
    label: Label,
    #[memo_props(covered_by = "version", reason = "the status version holds the app data the bar shows")]
    app: &'a mut PhotocraftApp,
}

fn status_region(region: &mut StatusRegion<'_>, ui: &mut egui::Ui) {
    let pane = ShellPane::new("document_status").edge(PaneEdge::Bottom).at(region.rect);
    ShellRegion::chrome(pane).label(region.label.clone()).show(ui, |ui, _| status_bar(region.app, ui));
    ui.expand_to_include_rect(region.rect);
}

/// The Pro status bar's word for `view`: "Fit" when the view settles on what Fit on Screen gives, so the view already
/// shows the document fitted; `None` otherwise, and outside Pro, where the bar keeps the percentage. The Classic bar
/// and a fitted check on a view without a document (`target`) have nothing to name.
///
/// `view` is the canvas's settled target, which the app's `View` carries back as f32 zoom and centre: a fresh fit
/// lands a hair away from those rounded values, so the two compare within f32's reach rather than exactly. A zoom the
/// user set is many f32 steps away from the fit unless they chose the fit zoom itself.
fn fit_state_label(pro: bool, view: Option<CanvasView>, target: Option<&ViewTarget>, pixels_per_point: f32) -> Option<&'static str> {
    if !pro {
        return None;
    }
    let (view, target) = (view?, target?);
    let mut fitted = view;
    ViewCommands::FitOnScreen.apply(&mut fitted, target, None, pixels_per_point, &ZoomScheme::PHOTOSHOP);
    let close = |a: f64, b: f64, slack: f64| (a - b).abs() <= slack * a.abs().max(b.abs()).max(1.0);
    (close(fitted.zoom, view.zoom, 1e-6) && close(fitted.center.x, view.center.x, 1e-5) && close(fitted.center.y, view.center.y, 1e-5))
        .then_some(tl!("Fit"))
}

/// The status bar: the zoom readout of the active document and the latest status
/// message, and at the far end the render-path note, the background redraw and the background jobs' progress with
/// Cancel (#210). The surrounding region replays while its version holds. The body and the trailing group each
/// replay separately, so a run that changed only one runs only that one. The bar stays the pane's direct child.
/// It fills the pane's height and centres its content there, where a memoized view around it
/// would be moved down onto the slot row's line and clipped at the window's bottom edge.
pub fn status_bar(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let job = crate::jobs_ui::status_job(app);
    let values = chrome_ui::status_values(app);
    let item = chrome_ui::status_item(&app.ui.chrome);
    let document = app.session.active().map(|st| Size::new(st.doc.size.width as f64, st.doc.size.height as f64));
    let zoom = crate::canvas::active_view(app).map(|view| view.zoom);
    let fit = app.session.active_index().and_then(|idx| {
        // The canvas fits with the theme's margin (`space.inset.fit`), so the same target call here must use it.
        let margin = f64::from(craft::ui::runtime::env::Env::of(ui).tokens.tokens().space.inset.fit);
        let target = crate::canvas::view_target(app, idx).fit_margin(margin);
        let pro = crate::theme::Tokens::get(ui.ctx()).pro;
        fit_state_label(pro, crate::canvas::active_target(app), Some(&target), app.canvas_ppp()).map(StatusMessage::new)
    });
    let message =
        (!app.ui.status.is_empty()).then(|| StatusMessage::new(app.ui.status.clone()).tone(if app.ui.status_error { Tone::Warn } else { Tone::Neutral }));
    let render_path = chrome_ui::render_path_label(app)
        .map(|(label, tip, command)| StatusMessage::new(label).tone(Tone::Warn).command(CommandRef::new(command)).tooltip(tip));
    let redraw = crate::background_redraw::progress(app);
    let progress = job.as_ref().map(|(_, progress)| progress.clone());
    // The bar may run each group more than once in a pass (it measures the trailing group first); each run sends into
    // its group's outbox, and the last of each kind of event applies below.
    let (mut body_sent, mut trailing_sent) = (Vec::new(), Vec::new());
    Bar::new("", BarKind::Status)
        .trailing(|ui, _| {
            let props = TrailingProps { render_path: render_path.clone(), redraw: redraw.clone(), job: progress.clone(), out: Outbox::new(&mut trailing_sent) };
            let _ = MemoView::new("status-bar-trailing", props, trailing_view).show(ui);
        })
        .show(ui, |ui, _| {
            let props =
                StatusProps { values: values.clone(), item, document, zoom, fit: fit.clone(), message: message.clone(), out: Outbox::new(&mut body_sent) };
            let _ = MemoView::new("status-bar", props, body_view).show(ui);
        });
    let (mut picked, mut edited, mut invalid_zoom, mut cancelled) = (None, None, None, false);
    for event in body_sent.into_iter().chain(trailing_sent) {
        match event {
            StatusEvent::Item(item) => picked = Some(item),
            StatusEvent::Zoom(new) => edited = Some(new),
            StatusEvent::InvalidZoom(invalid) => invalid_zoom = Some(invalid),
            StatusEvent::CancelJob => cancelled = true,
        }
    }
    if let Some(picked) = picked {
        chrome_ui::set_status_item(&mut app.ui.chrome, picked);
    }
    if let Some(zoom) = edited
        && let Some(i) = app.session.active_index()
    {
        let ppp = app.canvas_ppp();
        app.ui.views[i].set_zoom(zoom, ppp);
    }
    if cancelled && let Some((id, _)) = &job {
        crate::jobs_ui::cancel(app, *id);
    }
    chrome_ui::zoom_alert(app, invalid_zoom);
}

/// The status bar's trailing group, in a row of its own centred down the bar's height, so its members stand on the
/// body's line: the bar's end region lays its children out from its top, and a memoized view's content is a layout
/// room the bar's row does not reach into (#16352).
fn trailing_view(props: &mut TrailingProps<'_>, ui: &mut egui::Ui) {
    let centred = ui.layout().with_cross_align(egui::Align::Center);
    ui.with_layout(centred, |ui| Row::new().show(ui, |ui, _| trailing_members(props, ui)));
}

/// The members of the status bar's trailing group: the render-path note, the background redraw and the job.
fn trailing_members(props: &mut TrailingProps<'_>, ui: &mut egui::Ui) {
    if let Some(shown) = &props.render_path {
        shown.show(ui);
    }
    if let Some(progress) = &props.redraw {
        progress.widget().show(ui);
    }
    if let Some(progress) = &props.job
        && progress.widget().show(ui).cancelled
    {
        props.out.send(StatusEvent::CancelJob);
    }
}

/// The status bar's body, in a row of its own: a memoized view's content is a layout room the bar's row does not reach
/// into, so without it the message would sit at the top of the bar instead of on the readout's line (#16352).
fn body_view(props: &mut StatusProps<'_>, ui: &mut egui::Ui) {
    Row::new().show(ui, |ui, _| body_members(props, ui));
}

/// The members of the status bar's body: the readout, or "No document", and the status message.
fn body_members(props: &mut StatusProps<'_>, ui: &mut egui::Ui) {
    match (props.document, props.zoom) {
        (Some(size), Some(zoom)) => {
            if let Some(fit) = &props.fit {
                fit.show(ui);
            }
            let out = StatusReadout::new(Bind::given(zoom), size, props.item, &props.values).show(ui);
            if let Some(picked) = out.item {
                props.out.send(StatusEvent::Item(picked));
            }
            if let Some(zoom) = out.zoom_edits.value() {
                props.out.send(StatusEvent::Zoom(*zoom));
            }
            if let Some(invalid) = out.invalid_zoom {
                props.out.send(StatusEvent::InvalidZoom(invalid));
            }
        }
        (Some(_), None) => {}
        (None, _) => {
            StatusMessage::new(tl!("No document")).show(ui);
        }
    }
    // A command run with no document open still reports here (#1567: File › Automate › Batch).
    if let Some(shown) = &props.message {
        shown.show(ui);
    }
}

/// The status bar of a floating document window: the readout of its own document `doc` (the zoom field, then the item
/// picked in the main status bar's menu, which picking here changes too), as the reference application's floating
/// document windows have along their bottom (#16415). `view` is the window's canvas as its last pass showed it; a window
/// not shown yet has an empty bar. Returns a view the zoom field set.
pub(crate) fn document_window_status(app: &mut PhotocraftApp, ui: &mut egui::Ui, doc: usize, view: Option<CanvasView>) -> Option<CanvasView> {
    let values = chrome_ui::status_values_of(app, doc);
    let item = chrome_ui::status_item(&app.ui.chrome);
    let size = app.session.documents().get(doc).map(|st| Size::new(st.doc.size.width as f64, st.doc.size.height as f64));
    let (mut picked, mut edited, mut invalid_zoom) = (None, None, None);
    Bar::new("", BarKind::Status).show(ui, |ui, _| {
        if let (Some(size), Some(view)) = (size, view) {
            let out = StatusReadout::new(Bind::given(view.zoom), size, item, &values).show(ui);
            picked = out.item;
            edited = out.zoom_edits.value().map(|zoom| {
                let mut zoomed = view;
                zoomed.zoom = *zoom;
                zoomed
            });
            invalid_zoom = out.invalid_zoom;
        }
    });
    if let Some(picked) = picked {
        chrome_ui::set_status_item(&mut app.ui.chrome, picked);
    }
    chrome_ui::zoom_alert(app, invalid_zoom);
    edited
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::behavior::kurbo::{Point, Size};

    /// The Pro status bar draws "Fit" for the active view, not only the helper that names it: the
    /// canvas's first pass fits the new document, and the bar reads that view back.
    #[test]
    fn the_pro_status_bar_draws_fit_for_a_fitted_view() {
        use crate::app::framework::BuildApp as _;
        use egui::vec2;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use serde_json::json;

        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        app.run("file.new", json!({"width": 400, "height": 300})).unwrap();
        app.sync_views();
        let mut h = Harness::builder().with_size(vec2(1200.0, 900.0)).build_app(
            |ui, app: &mut PhotocraftApp| {
                egui::CentralPanel::default().show(ui, |ui| {
                    crate::canvas::testing::document_area(app, ui);
                    status_bar(app, ui);
                });
            },
            app,
        );
        PhotocraftApp::setup_context(&h.ctx, crate::theme::AppTheme::pro());
        h.run_steps(6);
        assert!(h.query_by_label("Fit").is_some(), "the Pro bar names the fitted view Fit");
    }

    /// The canvas at the device's interface scale (a 2000 x 1208 point window at ppp 1.56): the settled view the bar
    /// reads comes back through the app's `View`, which keeps the zoom and centre as f32, so a fresh fit misses it by
    /// a hair; the Pro bar still names a fitted document Fit (#20).
    #[test]
    fn the_pro_status_bar_draws_fit_at_the_device_scale() {
        use crate::app::framework::BuildApp as _;
        use egui::vec2;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use serde_json::json;

        for (width, height) in [(800, 600), (3000, 2000)] {
            let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
            app.run("file.new", json!({"width": width, "height": height})).unwrap();
            app.sync_views();
            let mut h = Harness::builder().with_size(vec2(2000.0, 1208.0)).with_pixels_per_point(1.56).build_app(
                |ui, app: &mut PhotocraftApp| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        crate::canvas::testing::document_area(app, ui);
                        status_bar(app, ui);
                    });
                },
                app,
            );
            PhotocraftApp::setup_context(&h.ctx, crate::theme::AppTheme::default());
            h.run_steps(6);
            assert!(h.query_by_label("Fit").is_some(), "the Pro bar names the fitted {width} x {height} document Fit");
        }
    }

    /// A 400 x 300 document centred in an 800 x 600 canvas at `zoom` (points per document unit, ppp 1).
    fn view(zoom: f64) -> CanvasView {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        CanvasView::new(rect, Point::new(200.0, 150.0), zoom)
    }

    #[test]
    fn status_bar_pro_shows_fit_state() {
        let target = ViewTarget::new(Size::new(400.0, 300.0));
        // A small document fitted at 100% is named Fit by the Pro bar...
        assert_eq!(fit_state_label(true, Some(view(1.0)), Some(&target), 1.0), Some("Fit"));
        // ...a zoomed-in view keeps the percentage...
        assert_eq!(fit_state_label(true, Some(view(2.0)), Some(&target), 1.0), None);
        // ...and the Classic bar never says Fit.
        assert_eq!(fit_state_label(false, Some(view(1.0)), Some(&target), 1.0), None);
        // A fractional fit reaches the bar as the f32 device zoom the app's View keeps: still the fit...
        let rect = egui::Rect::from_min_max(egui::pos2(8.0, 34.0), egui::pos2(1992.0, 1200.0));
        let target = ViewTarget::new(Size::new(3000.0, 2000.0)).fit_margin(20.0);
        let settled = CanvasView::new(rect, Point::new(1500.0, 1000.0), 0.5630000103926052);
        assert_eq!(fit_state_label(true, Some(settled), Some(&target), 1.56), Some("Fit"));
        // ...and a zoom a step away from it is not.
        let zoomed = CanvasView::new(rect, Point::new(1500.0, 1000.0), 0.575);
        assert_eq!(fit_state_label(true, Some(zoomed), Some(&target), 1.56), None);
    }
}
