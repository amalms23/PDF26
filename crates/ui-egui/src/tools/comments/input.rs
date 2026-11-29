use super::geometry::{
    CARET_SIZE, HANDLES, clamp_to, corner_ratio, drawn_box, frame, handle_pos, held, is_callout, is_markup, on_text, point_handle, reaches_points,
    reshapable, reshape_for, resizable, resized, snapped_caret,
};
use super::lasso::lassoed;
use super::paint::{closes_at, drawn_shape, drawn_stroke, edit_anchor, erase, moves_box_only, new_comment};
use super::pen::{MIN_STEP, PenSample, PenTrack};
use super::popups::has_popup;
use super::snap::{Snap, recognise};
use super::state::{Composer, ComposerKind, Gesture, HOLD_SLOP, Hold, PageCx};
use super::{Annotation, CommentPrefs, CommentTool, CommentView, DocInfo, DocView, Edit, Pos2, QuickTool, Rect, Shape, vec2};
use crate::page_cursor::{Layer, Subject};
use crate::page_keys::PageKeys;
use crate::page_router::{CommentPart, Hit, Owner, PagePress};

/// Comment input on one page, before text selection runs. `press` is what this page has to do with
/// the press the pages hold: a press on a comment where the tool reaches it ([`hit`]: the Select
/// tool, Fill & Sign over its marks, a shape tool over the selected shape's handles) is that
/// comment's, and one nobody holds is a commenting tool's. When another tool took this frame
/// (`taken`: Prepare, added content), the commenting tools leave it to that tool, as before; the
/// Select tool's click there still unselects. Returns `true` when
/// the pointer gesture belongs to commenting (text selection must ignore it).
pub(crate) fn page_input(ui: &egui::Ui, resp: &egui::Response, cx: &PageCx<'_>, press: PagePress, taken: bool, view: &mut DocView) -> bool {
    let (pointer, origin) = (cx.ptr.pos, cx.ptr.origin);
    let page_rect = cx.xf.rect;
    let free = press == PagePress::Free;
    let pressed_here = free && origin.is_some_and(|o| page_rect.contains(o));
    let over_page = pointer.is_some_and(|p| page_rect.contains(p));
    let owned = match press {
        PagePress::Mine(Owner::Comment { index, part }) => Some((index, part)),
        _ => None,
    };
    let caret_text = if cx.tool == QuickTool::Comment(CommentTool::Caret) { view.page_text(cx.page) } else { None };
    let cv = &mut view.comments;
    if cv.gesture.is_some() && cx.keys.take(ui.ctx(), egui::Key::Escape) {
        cv.gesture = None;
        return true;
    }
    // Copied comments on the pointer: a click places the bundle, centred where it is clicked,
    // on this page; a right-click lets it go. Nothing else on the page takes the click.
    if let Some(Gesture::Place { xfdf, bounds, .. }) = cv.gesture.clone() {
        if over_page {
            view.cursor.claim(Layer::Drag, egui::CursorIcon::Grabbing);
        }
        let cv = &mut view.comments;
        if resp.secondary_clicked() {
            cv.gesture = None;
            return true;
        }
        if resp.clicked()
            && over_page
            && cx.allowed
            && let Some(p) = pointer
        {
            let [x, y] = cx.to_user(p);
            let offset = [x - (bounds[0] + bounds[2]) / 2.0, y - (bounds[1] + bounds[3]) / 2.0];
            // Larger than the page it lands on (an A0 bundle on an A4 page): placed as it is,
            // and said so.
            if let Some(page) = cx.info.pages.get(cx.page) {
                let a = page.user_to_view((bounds[0] + offset[0]) as f32, (bounds[1] + offset[1]) as f32);
                let b = page.user_to_view((bounds[2] + offset[0]) as f32, (bounds[3] + offset[1]) as f32);
                let (w, h) = ((a[0] - b[0]).abs(), (a[1] - b[1]).abs());
                if w > page.width + 1.0 || h > page.height + 1.0 {
                    cv.notice = Some("The copied comments are larger than this page; they were placed as they are");
                }
            }
            cv.gesture = None;
            view.pending_edit = Some(Edit::PasteComments { xfdf, page: cx.page, offset: Some(offset) });
        }
        return true;
    }
    let moving = moving_on(view, cx.page);
    let gestures = Gestures { ui, resp, cx, pointer, origin, page_rect, pressed_here, over_page, free };
    match cx.tool {
        // The selected shape's handles, and Fill & Sign's marks, take their own presses.
        QuickTool::Comment(_) | QuickTool::Fill(_) if owned.is_some() || moving => select_input(ui, resp, cx, view, press, pointer, origin),
        // Neither a press nor a double-click or a key another tool took this frame.
        QuickTool::Comment(_) if taken => false,
        QuickTool::Comment(CommentTool::Lasso) => gestures.lasso(view),
        QuickTool::Comment(tool) if tool.draws() => gestures.draw_shape(view, tool),
        QuickTool::Comment(tool) if tool.clicks_points() => gestures.click_points(view, tool),
        QuickTool::Comment(CommentTool::Callout) => gestures.callout(view),
        QuickTool::Comment(CommentTool::Attach) => gestures.attach(view),
        QuickTool::Comment(CommentTool::Caret) => gestures.caret(view, caret_text.as_deref()),
        QuickTool::Comment(tool @ (CommentTool::Note | CommentTool::TextBox)) => gestures.note_or_box(view, tool),
        QuickTool::Select => select_input(ui, resp, cx, view, press, pointer, origin),
        _ => false,
    }
}

/// A comment (a Fill & Sign mark included) is being moved, resized or reshaped on `page`: it keeps
/// the page's frames until its gesture ends.
pub(crate) fn moving_on(view: &DocView, page: usize) -> bool {
    matches!(view.comments.gesture, Some(Gesture::Move { page: p, .. } | Gesture::Resize { page: p, .. } | Gesture::Reshape { page: p, .. }) if p == page)
}

/// What of the comments lies under `p`, for the cursor, the tip and the press: the one hit test
/// of this module. With the Select tool, the selected comment's point handles, then its resize
/// handles, then the topmost comment. With a Fill & Sign tool, the same over Fill & Sign's marks
/// only, as Acrobat picks them up: a press anywhere else places the tool's mark. With a shape
/// tool (rectangle, oval, line, polygon…), only the selected comment's handles, so the shape just
/// drawn can be resized straight away (#2338); a press anywhere else, the shape itself included,
/// draws. `None` with other tools, off the page, or with comments hidden. `on_link`: a link lies
/// under `p` ([`crate::link_ui::hit`]).
pub(crate) fn hit(cx: &PageCx<'_>, view: &DocView, p: Pos2, on_link: bool) -> Option<Hit> {
    if cx.hidden || !cx.xf.rect.contains(p) {
        return None;
    }
    let pick: fn(&Annotation) -> bool = match cx.tool {
        QuickTool::Select => |_| true,
        // The Lasso: what it selected (the handles, then anywhere in its box) takes a drag; a
        // press anywhere else draws a new loop.
        QuickTool::Comment(CommentTool::Lasso) => {
            if matches!(view.comments.gesture, Some(Gesture::Draw { .. })) {
                return None;
            }
            |_| true
        }
        QuickTool::Fill(_) => |a| a.fill_sign,
        QuickTool::Comment(tool) if (tool.draws() || tool.clicks_points()) && tool != CommentTool::Eraser => {
            // A polygon being clicked out keeps its clicks, even near an old shape's handle.
            if view.comments.gesture.is_some() {
                return None;
            }
            |_| true
        }
        _ => return None,
    };
    let bodies = matches!(cx.tool, QuickTool::Select | QuickTool::Fill(_));
    if let Some(a) = view.comments.selected.filter(|(page, _)| *page == cx.page).and_then(|(_, i)| cx.get(i)).filter(|a| pick(a) && cx.allowed) {
        if reaches_points(cx.tool)
            && reshapable(a)
            && let Some(point) = point_handle(cx, a, p)
        {
            return Some(Hit::new(Owner::Comment { index: a.index, part: CommentPart::Point(point) }, Layer::Handle, point_cursor(Some(a), point)));
        }
        if resizable(a)
            && let Some((x, y)) = HANDLES.into_iter().find(|h| handle_pos(cx.frame_rect(a), *h).distance(p) <= 7.0)
        {
            let icon = match (x, y) {
                (0, _) => egui::CursorIcon::ResizeVertical,
                (_, 0) => egui::CursorIcon::ResizeHorizontal,
                (-1, -1) | (1, 1) => egui::CursorIcon::ResizeNwSe,
                _ => egui::CursorIcon::ResizeNeSw,
            };
            return Some(Hit::new(Owner::Comment { index: a.index, part: CommentPart::Handle(x, y) }, Layer::Handle, icon));
        }
    }
    // The Lasso's selection on this page takes a press anywhere in the box around it (thin strokes
    // are hard to hit with a pen): its comment with the handles, or the first, takes the drag,
    // which moves them all. Nothing else here is the Lasso's.
    if cx.tool == QuickTool::Comment(CommentTool::Lasso) {
        let cv = &view.comments;
        if !cx.allowed || !lasso_box(cx, cv)?.expand(12.0).contains(p) {
            return None;
        }
        let index = cv.selected.filter(|(page, _)| *page == cx.page).or_else(|| cv.also.iter().copied().find(|(page, _)| *page == cx.page))?.1;
        return Some(Hit::new(Owner::Comment { index, part: CommentPart::Body }, Layer::Placed, egui::CursorIcon::Move));
    }
    // A group subordinate (`/RT /Group`) stands for its primary (ISO 32000-2 §12.5.6.2): a click
    // there selects the group. Only a click: a drag still moves what is under the pointer.
    let (a, member) = match cx.comment_at(p) {
        Some(a) => (a, false),
        None => (cx.click_target(p)?, true),
    };
    let a = Some(a).filter(|a| bodies && pick(a))?;
    // A click on a highlight over a link follows the link, so the link's hand and tip show there.
    if cx.tool == QuickTool::Select && a.subtype == "Highlight" && on_link {
        return None;
    }
    let markup = on_text(a);
    let icon = if cx.allowed && !markup { egui::CursorIcon::Move } else { egui::CursorIcon::PointingHand };
    // Text markup does not move: a click selects it, a drag across it selects the text.
    Some(Hit { declines_drag: markup || member, ..Hit::new(Owner::Comment { index: a.index, part: CommentPart::Body }, layer(a), icon) })
}

/// The box around the Lasso's selection on this page, on screen.
pub(super) fn lasso_box(cx: &PageCx<'_>, cv: &CommentView) -> Option<Rect> {
    cv.selection().into_iter().filter(|(page, _)| *page == cx.page).filter_map(|(_, i)| cx.get(i)).map(|a| cx.frame_rect(a)).reduce(|a, b| a.union(b))
}

/// The layer a comment's body lies on: what a drag moves whole (a note, a shape, a signature, a
/// Fill & Sign mark) is placed on the page, over a form field; text markup lies on the text, under
/// one.
fn layer(a: &Annotation) -> Layer {
    if a.fill_sign || !is_markup(&a.subtype) { Layer::Placed } else { Layer::Comment }
}

/// The comment a right-click at `p` is on: the topmost, with every tool, as a comment's menu shows
/// whatever tool is active; on a group subordinate (`/RT /Group`), its group's primary, so the menu
/// offers the comment's actions (ISO 32000-2 §12.5.6.2). A highlight over a link is the highlight's
/// here (a left click on it follows the link, [`hit`]). `None` off the page or with comments hidden.
pub(crate) fn context_hit(cx: &PageCx<'_>, p: Pos2) -> Option<Hit> {
    if cx.hidden || !cx.xf.rect.contains(p) {
        return None;
    }
    let a = cx.click_target(p)?;
    Some(Hit::new(Owner::Comment { index: a.index, part: CommentPart::Body }, layer(a), egui::CursorIcon::Default))
}

/// A right-click at `p` on this page: the page's menu is anchored there (Delete page, Paste, Copy
/// Image, a note added here).
pub(crate) fn anchor(cx: &PageCx<'_>, p: Pos2, view: &mut DocView) {
    view.comments.context_at = Some((cx.page, cx.to_user(p)));
}

/// A right-click at `p` on comment `index` of this page ([`context_hit`], when it wins there)
/// selects it, remembering the group subordinate under `p` when it is that group's primary; one on
/// anything else selects none.
pub(crate) fn context(cx: &PageCx<'_>, p: Pos2, index: Option<usize>, view: &mut DocView) {
    match index {
        // `index` is what the right-click is on ([`context_hit`]): no second look at the point.
        Some(i) => match cx.get(i) {
            Some(a) => view.comments.pick(cx, p, a),
            None => view.comments.select(Some((cx.page, i))),
        },
        None => view.comments.select(None),
    }
}

/// Whether the page shows a tip for what lies under the pointer (a comment, a signature's badge)
/// with `tool`: not with Fill & Sign, whose placement stays clear; not while drawing freehand,
/// where it would cover the next stroke (#429); and not while a comment is moved, resized or drawn.
pub(crate) fn tips_shown(tool: QuickTool, view: &DocView) -> bool {
    let freehand = matches!(tool, QuickTool::Comment(CommentTool::Ink | CommentTool::FreehandHighlight | CommentTool::Eraser));
    !(matches!(tool, QuickTool::Fill(_)) || freehand || view.comments.gesture.is_some())
}

/// The tip for the comment under the pointer, with any tool, beside that tool's own cursor: Acrobat
/// shows a comment's tooltip whatever tool is active. Not where [`tips_shown`] says no.
pub(crate) fn describe(cx: &PageCx<'_>, view: &mut DocView) {
    if !tips_shown(cx.tool, view) {
        return;
    }
    let Some(p) = cx.ptr.pos else { return };
    // Inspection sorts comments by position, but the renderer paints them in `/Annots` order: the
    // tip is that of the one drawn on top, among those with something to say (#3620).
    let top = cx
        .comments()
        // An open pop-up already shows the comment: no tooltip over it.
        .filter(|a| !a.popup.is_some_and(|w| w.open))
        .filter_map(|a| {
            let marker = cx.comment_marker_rect(a).is_some_and(|r| r.contains(p));
            if !marker && !cx.screen_rects(a).any(|r| r.contains(p)) {
                return None;
            }
            hover_tip(a, cx.prefs).map(|text| (marker, a.index, text))
        })
        .max_by_key(|(marker, index, _)| (*marker, *index));
    if let Some((_, _, text)) = top {
        view.cursor.describe(Subject::Comment, text);
    }
}

/// What hovering `a` says, as Acrobat's popups do. Replies and Fill & Sign's marks (typed text,
/// checks, signatures) say nothing: they are page content being edited, not comments. Neither
/// does a highlight with no text of its own, when the preferences say so.
pub(super) fn hover_tip(a: &Annotation, prefs: &CommentPrefs) -> Option<String> {
    let empty_highlight = a.subtype == "Highlight" && a.contents.as_deref().is_none_or(str::is_empty);
    if a.is_reply() || a.fill_sign || prefs.hide_empty_highlight_hover && empty_highlight {
        return None;
    }
    let who = a.author.clone().unwrap_or_else(|| a.subtype.clone());
    let body = a.contents.clone().unwrap_or_default();
    Some(if body.is_empty() { who } else { format!("{who}\n{body}") })
}

/// The Select tool: select, move, resize, edit, delete, on the comment the press is on and the
/// part of it (`press`, from [`hit`]). The cursor comes from [`hit`] too. A click on this page on
/// anything else (a link, a field, added text, the page) leaves comments unselected; one that
/// began off the pages is no page's.
fn select_input(
    ui: &egui::Ui,
    resp: &egui::Response,
    cx: &PageCx<'_>,
    view: &mut DocView,
    press: PagePress,
    pointer: Option<Pos2>,
    origin: Option<Pos2>,
) -> bool {
    let owner = match press {
        PagePress::Mine(Owner::Comment { index, part }) => cx.get(index).map(|a| (a, part)),
        _ => None,
    };
    let cv = &mut view.comments;
    let mut consumed = false;
    if cx.ptr.drag_started
        && let (Some((a, part)), Some(o)) = (owner, origin)
    {
        match part {
            CommentPart::Point(point) => {
                let points = a.points.iter().map(|q| [f64::from(q[0]), f64::from(q[1])]).collect();
                cv.gesture = Some(Gesture::Reshape { page: cx.page, index: a.index, point, points });
                consumed = true;
            }
            CommentPart::Handle(x, y) => {
                // On screen, the image is also turned by the view's rotation.
                let turned = !cx.xf.rot.is_multiple_of(180);
                let aspect_ratio = view.signature_drag.aspect_ratio(cx.page, a.index).map(|ratio| if turned { ratio.recip() } else { ratio });
                // A drawn signature keeps its shape from the corners, as image signatures do.
                let aspect_ratio = aspect_ratio.or_else(|| {
                    let r = cx.frame_rect(a);
                    (a.fill_sign && a.subtype == "Ink" && r.height() > 0.0).then(|| r.width() / r.height())
                });
                cv.gesture = Some(Gesture::Resize { page: cx.page, index: a.index, handle: (x, y), from: o, aspect_ratio });
                consumed = true;
            }
            CommentPart::Body if !on_text(a) => {
                // Dragging one of several selected comments moves them all; any other drag starts
                // a selection of its own.
                let grabbed = (cx.page, a.index);
                if !cv.is_selected(grabbed) {
                    // A press on a group picks its member under the pointer (`CommentView::pick`).
                    cv.pick(cx, o, a);
                } else {
                    // The grabbed one takes the handles; the one that had them stays selected.
                    if let Some(previous) = cv.selected.replace(grabbed)
                        && previous != grabbed
                    {
                        cv.also.push(previous);
                    }
                    cv.also.retain(|k| *k != grabbed);
                }
                cv.reveal = true;
                if cx.allowed {
                    cv.gesture = Some(Gesture::Move { page: cx.page, index: a.index, from: o });
                }
                consumed = true;
            }
            CommentPart::Body => {}
        }
    }
    let live =
        matches!(cv.gesture, Some(Gesture::Move { page, .. } | Gesture::Resize { page, .. } | Gesture::Reshape { page, .. }) if page == cx.page);
    if live {
        consumed = true;
    }
    // A move, resize or reshape ends where its drag stops. One whose release the pages missed (the
    // button is up, and no drag stopped here) ends with nothing applied: where it came up is not
    // known, and the pointer may be anywhere by now.
    if live && !resp.drag_stopped() && !cx.ptr.primary_down {
        cv.gesture = None;
    }
    if resp.drag_stopped()
        && let Some(p) = pointer
    {
        finish_select_gesture(ui, cx, view, p);
    }
    let cv = &mut view.comments;
    // (egui clears the press origin on release, so clicks are located by the pointer.)
    let on_page = pointer.is_some_and(|p| cx.xf.rect.contains(p));
    if resp.clicked() && on_page {
        // A click elsewhere (a link beneath text highlighting included: it follows the link; a
        // form field; added text) leaves comments unselected.
        match owner {
            // A tap inside the Lasso's selection keeps it whole.
            Some(_) if cx.tool == QuickTool::Comment(CommentTool::Lasso) => consumed = true,
            Some((a, _)) => {
                // ⌘/Ctrl-click (or ⇧-click) adds the comment to the selection, as in Acrobat.
                if ui.input(|i| i.modifiers.command || i.modifiers.shift) {
                    cv.toggle((cx.page, a.index));
                } else {
                    match pointer {
                        Some(p) => cv.pick(cx, p, a),
                        None => cv.select_only((cx.page, a.index)),
                    }
                }
                cv.reveal = true;
                consumed = true;
            }
            None if press != PagePress::Elsewhere => cv.clear_selection(),
            None => {}
        }
    }
    if (resp.double_clicked() || resp.triple_clicked())
        && on_page
        && cx.allowed
        && let Some((a, _)) = owner
    {
        cv.select_only((cx.page, a.index));
        // A double-click opens the comment's pop-up window, as in Acrobat; a text box, whose
        // text is the comment itself, is edited in place.
        if has_popup(a) {
            if !a.popup.is_some_and(|p| p.open) {
                view.pending_edit = Some(Edit::SetAnnotationPopup { page: cx.page, index: a.index, rect: None, open: Some(true) });
            }
            return true;
        }
        cv.composer = Some(Composer {
            page: cx.page,
            at: edit_anchor(cx.info, a),
            kind: ComposerKind::Edit(a.index),
            text: a.contents.clone().unwrap_or_default(),
            focus: true,
        });
        consumed = true;
    }
    consumed
}

/// The end of a move, resize or reshape the Select tool began on this page: the edit it makes,
/// for the pointer released at `p`.
fn finish_select_gesture(ui: &egui::Ui, cx: &PageCx<'_>, view: &mut DocView, p: Pos2) {
    match view.comments.gesture.clone() {
        Some(Gesture::Move { page, index, from }) if page == cx.page => {
            view.comments.gesture = None;
            let (a, b) = (cx.to_user(from), cx.to_user(p));
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            if from.distance(p) >= 2.0 {
                // A callout dragged by its text box moves the box alone: its arrow point stays.
                if let Some(a) = cx.get(index).filter(|a| moves_box_only(cx, a, from)) {
                    let f = frame(a, cx.rotation()).map(f64::from);
                    view.pending_edit = Some(Edit::ResizeAnnotation { page, index, rect: [f[0] + dx, f[1] + dy, f[2] + dx, f[3] + dy] });
                    return;
                }
                // The other selected comments on this page (not text markup or a Replace Text
                // caret, which are where their text is, nor a locked one, which would refuse the
                // whole step) move with the dragged one, as one undo step.
                let others: Vec<usize> = view
                    .comments
                    .also
                    .iter()
                    .filter(|(p, i)| *p == page && *i != index && cx.get(*i).is_some_and(|a| !on_text(a) && !a.locked))
                    .map(|(_, i)| *i)
                    .collect();
                view.pending_edit = Some(if others.is_empty() {
                    Edit::MoveAnnotation { page, index, dx, dy }
                } else {
                    let edits = std::iter::once(index).chain(others).map(|index| Edit::MoveAnnotation { page, index, dx, dy }).collect();
                    Edit::Batch { label: tl!("Move comments").to_owned(), edits }
                });
            }
        }
        Some(Gesture::Resize { page, index, handle, from, aspect_ratio }) if page == cx.page => {
            view.comments.gesture = None;
            if let Some(a) = cx.get(index) {
                let from_rect = cx.frame_rect(a);
                let shift = ui.input(|i| i.modifiers.shift);
                let r = resized(from_rect, handle, p - from, corner_ratio(from_rect, aspect_ratio, shift));
                let rect = a.rect_for_shown(cx.rect_to_user(r), cx.rotation());
                if r.width() >= 4.0 && r.height() >= 4.0 {
                    view.pending_edit = Some(Edit::ResizeAnnotation { page, index, rect });
                }
            }
        }
        Some(Gesture::Reshape { page, index, point, points }) if page == cx.page => {
            view.comments.gesture = None;
            let shift = ui.input(|i| i.modifiers.shift);
            let moved = points.get(point).is_some_and(|q| cx.to_screen(*q).distance(p) >= 2.0);
            if moved && let Some(a) = cx.get(index) {
                view.pending_edit = Some(Edit::ReshapeAnnotation { page, index, points: reshape_for(a, &points, point, cx.to_user(p), shift) });
            }
        }
        _ => {}
    }
}

/// After text selection ran: a markup tool turns a finished selection into a comment; Replace
/// Text asks for the replacement.
pub(crate) fn page_after_text(resp: &egui::Response, cx: &PageCx<'_>, view: &mut DocView) {
    let QuickTool::Comment(tool) = cx.tool else { return };
    let finished = resp.drag_stopped_by(egui::PointerButton::Primary) || resp.double_clicked();
    if tool == CommentTool::ReplaceText && cx.allowed && finished {
        if let Some((page, quads)) = view.selection_quads(cx.info).filter(|(p, _)| *p == cx.page) {
            view.clear_selection();
            let last = quads.last().copied().unwrap_or_default();
            let at = [last[2].max(last[6]), last[1].max(last[3])];
            view.comments.replace = Some(quads);
            view.comments.composer = Some(Composer { page, at, kind: ComposerKind::Replace, text: String::new(), focus: true });
        }
        return;
    }
    if tool.markup().is_none() || !cx.allowed || !finished {
        return;
    }
    if let Some(kind) = tool.markup()
        && let Some((page, quads)) = view.selection_quads(cx.info).filter(|(p, _)| *p == cx.page)
    {
        view.clear_selection();
        view.pending_edit = Some(new_comment(cx, tool, Shape::TextMarkup { kind, quads }, String::new()));
        let _ = page;
    }
}

/// What the pointer is doing on one page, for the comment tools that draw or place things.
#[derive(Clone, Copy)]
struct Gestures<'a> {
    ui: &'a egui::Ui,
    resp: &'a egui::Response,
    cx: &'a PageCx<'a>,
    pointer: Option<Pos2>,
    origin: Option<Pos2>,
    page_rect: Rect,
    /// The press began on this page, and nobody holds it: the tool's.
    pressed_here: bool,
    over_page: bool,
    /// Nobody holds the press, and it began on this page, or no button is down.
    free: bool,
}

impl Gestures<'_> {
    /// The tool's own click: one nobody holds.
    fn clicked(&self) -> bool {
        self.free && self.resp.clicked()
    }

    fn draw_shape(&self, view: &mut DocView, tool: CommentTool) -> bool {
        // Shift holds a line level or plumb (ortho).
        let shift = self.resp.ctx.input(|i| i.modifiers.shift);
        let Self { ui, resp, cx, pointer, origin, page_rect, pressed_here, over_page, .. } = *self;
        let cv = &mut view.comments;
        if !cx.allowed {
            return false;
        }
        if over_page {
            view.cursor.claim(Layer::ToolArea, egui::CursorIcon::Crosshair);
        }
        gather_lead(cv, cx, pressed_here);
        if cx.ptr.drag_started
            && pressed_here
            && let Some(o) = origin
        {
            let lead = std::mem::take(&mut cv.pen_lead);
            let mut points = vec![cx.to_user(o)];
            // A freehand stroke starts its pen where it was pressed, at the press's pressure,
            // and goes on through the samples before the drag began.
            let now = ui.input(|i| i.time);
            cv.pen = freehand(cx, tool).then(|| start_pen(cx, tool, page_rect, o, &lead, &mut points, now));
            cv.gesture = Some(Gesture::Draw { page: cx.page, tool, points });
            cv.hold = None;
            cv.select(None);
        }
        let now = ui.input(|i| i.time);
        if let Some(Gesture::Draw { page, tool, points }) = cv.gesture.as_mut()
            && *page == cx.page
            && let Some(p) = pointer
        {
            let p = clamp_to(page_rect, p);
            let u = cx.to_user(p);
            let straight = *tool == CommentTool::FreehandHighlight && cx.prefs.straight_marker;
            if straight {
                // The straight highlighter: from the press to the pen, held level when it is
                // nearly so (along a line of text) or with Shift.
                points.truncate(1);
                let level = points.first().is_some_and(|f| (u[1] - f[1]).abs() <= 0.08 * (u[0] - f[0]).abs());
                let to = if level { points.first().map_or(u, |f| [u[0], f[1]]) } else { held(points.first(), u, shift) };
                points.push(to);
            } else if *tool == CommentTool::Eraser {
                // The eraser rubs where the pointer went, every sample of it.
                for s in frame_samples(cx, p) {
                    let s = clamp_to(page_rect, s.pos);
                    if points.last().is_none_or(|l| cx.to_screen(*l).distance(s) >= 1.0) {
                        points.push(cx.to_user(s));
                    }
                }
            } else if matches!(*tool, CommentTool::Ink | CommentTool::FreehandHighlight) {
                // A stroke that snapped to a shape keeps it; the pen moving on changes nothing.
                let snapped = cv.hold.as_ref().is_some_and(|h| h.snap.is_some());
                let pen = &cx.prefs.pen;
                let varies = pen.varies(*tool == CommentTool::FreehandHighlight);
                let track = cv.pen.get_or_insert_with(|| PenTrack::new(now));
                if !snapped {
                    // Every sample of the frame, not just where the pen is now: a stylus reports
                    // several a frame. Points already drawn never move.
                    pen_points(cx, page_rect, track, points, &frame_samples(cx, p), now, varies);
                    track.predicted = track.ahead(pen).into_iter().map(|q| cx.to_user(clamp_to(page_rect, q))).collect();
                } else {
                    track.predicted.clear();
                }
                if pen.snap_shapes {
                    rest(&mut cv.hold, *tool, points, p, now, pen.snap_hold);
                    // Holding still sends no events: wake up to see the pen has rested.
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
                }
            } else {
                points.truncate(1);
                let line = matches!(*tool, CommentTool::Line | CommentTool::Arrow);
                points.push(held(points.first(), u, line && shift));
            }
        }
        if resp.drag_stopped()
            && let Some(Gesture::Draw { page, tool, mut points }) = cv.gesture.clone()
            && page == cx.page
        {
            cv.gesture = None;
            let snap = cv.hold.take().and_then(|h| h.snap);
            let track = cv.pen.take();
            let mut widths = track.map(|t| t.widths).unwrap_or_default();
            // The stroke ends exactly where the pen lifted: a smoothed one, a little behind a
            // quick pen, finishes its last stretch (no point already drawn moves).
            if freehand(cx, tool)
                && let Some(p) = pointer
            {
                let end = clamp_to(page_rect, p);
                if points.last().is_some_and(|l| cx.to_screen(*l).distance(end) >= MIN_STEP) {
                    points.push(cx.to_user(end));
                    widths.push(widths.last().copied().unwrap_or(1.0));
                }
            }
            if tool == CommentTool::Eraser {
                view.pending_edit = erase(cx, &points);
            } else if let Some(snap) = snap {
                // Held still at the end: the clean shape instead of the stroke. The highlighter
                // keeps its look along a straight stroke.
                let shape = match (&snap, tool) {
                    (Snap::Line { from, to }, CommentTool::FreehandHighlight) => Shape::FreehandHighlight { strokes: vec![vec![*from, *to]] },
                    _ => snap.shape(),
                };
                cv.settle(now, page, tool, &snap.outline(), &[]);
                view.pending_edit = Some(new_comment(cx, tool, shape, String::new()));
            } else if freehand(cx, tool) {
                if let Some((shape, points, widths)) = drawn_stroke(cx, tool, &points, &widths) {
                    cv.settle(now, page, tool, &points, &widths);
                    view.pending_edit = Some(new_comment(cx, tool, shape, String::new()));
                }
            } else if let Some(shape) = drawn_shape(tool, &points) {
                cv.settle(now, page, tool, &points, &[]);
                view.pending_edit = Some(new_comment(cx, tool, shape, String::new()));
            }
        }
        // A quick press/release does not start an egui drag, but Acrobat's Draw tool treats
        // it as a one-point ink stroke (a dot). The appearance uses round line caps, so a
        // single PDF point is visible and remains editable like any other drawing.
        if matches!(tool, CommentTool::Ink | CommentTool::FreehandHighlight)
            && self.clicked()
            && over_page
            && let Some(p) = pointer
        {
            // As wide as the pen pressed (or a press's width without pressure).
            let pressure = cx.ptr.samples.last().and_then(|s| s.pressure);
            let mut track = PenTrack::new(ui.input(|i| i.time));
            let varies = cx.prefs.pen.varies(tool == CommentTool::FreehandHighlight);
            let width = track.feed(&[PenSample { pos: p, pressure }], ui.input(|i| i.time), &cx.prefs.pen, varies).first().map_or(1.0, |(_, w)| *w);
            if let Some((shape, points, widths)) = drawn_stroke(cx, tool, &[cx.to_user(p)], &[width]) {
                cv.select(None);
                let now = ui.input(|i| i.time);
                cv.settle(now, cx.page, tool, &points, &widths);
                view.pending_edit = Some(new_comment(cx, tool, shape, String::new()));
            }
        }
        true
    }

    /// The Lasso: a loop dragged out selects what it takes on this page ([`lassoed`]); a tap off
    /// the selection lets it go. A drag inside the selection moves it ([`hit`]).
    fn lasso(&self, view: &mut DocView) -> bool {
        let Self { resp, cx, pointer, origin, page_rect, pressed_here, over_page, .. } = *self;
        if over_page {
            view.cursor.claim(Layer::ToolArea, egui::CursorIcon::Crosshair);
        }
        let cv = &mut view.comments;
        if cx.ptr.drag_started
            && pressed_here
            && let Some(o) = origin
        {
            cv.gesture = Some(Gesture::Draw { page: cx.page, tool: CommentTool::Lasso, points: vec![cx.to_user(o)] });
            cv.clear_selection();
        }
        if let Some(Gesture::Draw { page, tool: CommentTool::Lasso, points }) = cv.gesture.as_mut()
            && *page == cx.page
            && let Some(p) = pointer
        {
            let p = clamp_to(page_rect, p);
            if points.last().is_none_or(|l| cx.to_screen(*l).distance(p) >= 3.0) {
                points.push(cx.to_user(p));
            }
        }
        if resp.drag_stopped()
            && let Some(Gesture::Draw { page, tool: CommentTool::Lasso, points }) = cv.gesture.clone()
            && page == cx.page
        {
            cv.gesture = None;
            let mut taken = lassoed(cx, &points).into_iter();
            cv.clear_selection();
            if let Some(first) = taken.next() {
                cv.select_only((page, first));
                cv.also = taken.map(|i| (page, i)).collect();
            }
        }
        if self.clicked() && over_page {
            cv.clear_selection();
        }
        true
    }

    fn click_points(&self, view: &mut DocView, tool: CommentTool) -> bool {
        // Shift holds the next side of connected lines, a polygon or a cloud level or plumb.
        let shift = self.resp.ctx.input(|i| i.modifiers.shift);
        let Self { ui, resp, cx, pointer, over_page, .. } = *self;
        let cv = &mut view.comments;
        if !cx.allowed {
            return false;
        }
        if over_page {
            view.cursor.claim(Layer::ToolArea, egui::CursorIcon::Crosshair);
        }
        // The menu's Complete is taken by the page the drawing is on: every page on screen
        // passes here in a frame, and an earlier one must not swallow it. With no drawing
        // left, a request is stale.
        let drawing_here = match &cv.gesture {
            Some(Gesture::Draw { page, .. }) => *page == cx.page,
            _ => {
                cv.finish_request = false;
                false
            }
        };
        let finish = resp.double_clicked() || cx.keys.pressed(ui.ctx(), egui::Key::Enter) || (drawing_here && std::mem::take(&mut cv.finish_request));
        // Backspace (or Delete) takes back the last point, e.g. after a wrong click; Undo does too.
        // Only while a drawing is in progress: otherwise Delete belongs to the selected comment.
        if matches!(cv.gesture, Some(Gesture::Draw { page, .. }) if page == cx.page)
            && !ui.ctx().egui_wants_keyboard_input()
            && (cx.keys.take(ui.ctx(), egui::Key::Backspace) || cx.keys.take(ui.ctx(), egui::Key::Delete))
        {
            cv.undo_point();
            return true;
        }
        if self.clicked()
            && over_page
            && let Some(p) = pointer
        {
            let u = cx.to_user(p);
            match cv.gesture.as_mut() {
                Some(Gesture::Draw { page, tool: t, points }) if *page == cx.page && *t == tool => {
                    // Clicking the first point again closes a polygon.
                    let closes = closes_at(cx, tool, points, p);
                    let u = held(points.last(), u, shift);
                    let repeat = points.last().is_some_and(|l| cx.to_screen(*l).distance(cx.to_screen(u)) < 2.0);
                    if closes {
                        let pts = std::mem::take(points);
                        cv.gesture = None;
                        if let Some(shape) = drawn_shape(tool, &pts) {
                            view.pending_edit = Some(new_comment(cx, tool, shape, String::new()));
                        }
                        return true;
                    }
                    if !repeat {
                        points.push(u);
                    }
                }
                _ => {
                    cv.gesture = Some(Gesture::Draw { page: cx.page, tool, points: vec![u] });
                    cv.select(None);
                }
            }
        }
        if finish
            && let Some(Gesture::Draw { page, tool: t, points }) = cv.gesture.clone()
            && page == cx.page
            && t == tool
        {
            cv.gesture = None;
            if let Some(shape) = drawn_shape(tool, &points) {
                view.pending_edit = Some(new_comment(cx, tool, shape, String::new()));
            }
        }
        true
    }

    fn callout(&self, view: &mut DocView) -> bool {
        let Self { resp, cx, pointer, origin, page_rect, pressed_here, over_page, .. } = *self;
        let cv = &mut view.comments;
        // Drag from what the callout points at to where its text box goes.
        if !cx.allowed {
            return false;
        }
        if over_page {
            view.cursor.claim(Layer::ToolArea, egui::CursorIcon::Crosshair);
        }
        if cx.ptr.drag_started
            && pressed_here
            && let Some(o) = origin
        {
            cv.gesture = Some(Gesture::Draw { page: cx.page, tool: CommentTool::Callout, points: vec![cx.to_user(o)] });
            cv.select(None);
        }
        if let Some(Gesture::Draw { page, points, .. }) = cv.gesture.as_mut()
            && *page == cx.page
            && let Some(p) = pointer
        {
            points.truncate(1);
            points.push(cx.to_user(clamp_to(page_rect, p)));
        }
        if resp.drag_stopped()
            && let Some(Gesture::Draw { page, points, .. }) = cv.gesture.clone()
            && page == cx.page
        {
            cv.gesture = None;
            if let [point, at] = points[..]
                && (point[0] - at[0]).hypot(point[1] - at[1]) >= 8.0
            {
                cv.composer = Some(Composer { page, at, kind: ComposerKind::Callout { point }, text: String::new(), focus: true });
            }
        }
        true
    }

    fn attach(&self, view: &mut DocView) -> bool {
        let Self { cx, pointer, over_page, .. } = *self;
        let cv = &mut view.comments;
        if !cx.allowed {
            return false;
        }
        if over_page {
            view.cursor.claim(Layer::ToolArea, egui::CursorIcon::Crosshair);
        }
        if self.clicked()
            && over_page
            && let Some(p) = pointer
        {
            cv.attach_at = Some((cx.page, cx.to_user(p)));
            cv.select(None);
        }
        true
    }

    fn caret(&self, view: &mut DocView, caret_text: Option<&pdfcraft_render::PageText>) -> bool {
        let Self { cx, pointer, over_page, .. } = *self;
        let cv = &mut view.comments;
        if !cx.allowed {
            return false;
        }
        if over_page {
            view.cursor.claim(Layer::ToolArea, egui::CursorIcon::Text);
        }
        if self.clicked()
            && over_page
            && let Some(p) = pointer
        {
            let (vx, vy) = cx.xf.screen_to_view(p);
            let snapped = cx.info.pages.get(cx.page).zip(caret_text).and_then(|(page, t)| snapped_caret(page, t, vx, vy));
            let (at, size) = snapped.unwrap_or_else(|| (cx.to_user(p), CARET_SIZE));
            cv.composer = Some(Composer { page: cx.page, at, kind: ComposerKind::Caret { size }, text: String::new(), focus: true });
            cv.select(None);
        }
        true
    }

    fn note_or_box(&self, view: &mut DocView, tool: CommentTool) -> bool {
        let Self { resp, cx, pointer, origin, page_rect, pressed_here, over_page, .. } = *self;
        let cv = &mut view.comments;
        if !cx.allowed {
            return false;
        }
        if over_page {
            view.cursor.claim(Layer::ToolArea, egui::CursorIcon::Crosshair);
        }
        // A text box also takes a drag, as in Acrobat: the box is drawn at that size and its
        // text wraps inside it (#2669).
        if tool == CommentTool::TextBox {
            if cx.ptr.drag_started
                && pressed_here
                && let Some(o) = origin
            {
                cv.gesture = Some(Gesture::Draw { page: cx.page, tool, points: vec![cx.to_user(o)] });
                cv.select(None);
            }
            if let Some(Gesture::Draw { page, points, .. }) = cv.gesture.as_mut()
                && *page == cx.page
                && let Some(p) = pointer
            {
                points.truncate(1);
                points.push(cx.to_user(clamp_to(page_rect, p)));
            }
            if resp.drag_stopped()
                && let Some(Gesture::Draw { page, points, .. }) = cv.gesture.clone()
                && page == cx.page
            {
                cv.gesture = None;
                if let (Some(first), Some(last)) = (points.first(), points.last()) {
                    let r = Rect::from_two_pos(cx.to_screen(*first), cx.to_screen(*last));
                    // A drag of a few pixels is a click: the box fits its text.
                    let drawn =
                        (r.width() >= 6.0 && r.height() >= 6.0).then(|| cx.info.pages.get(page)).flatten().map(|p| drawn_box(p, *first, *last));
                    let (at, size) = drawn.map_or((*first, None), |(at, size)| (at, Some(size)));
                    cv.composer = Some(Composer { page, at, kind: ComposerKind::TextBox { size }, text: String::new(), focus: true });
                }
            }
        }
        if self.clicked()
            && over_page
            && let Some(p) = pointer
        {
            let kind = if tool == CommentTool::Note { ComposerKind::Note } else { ComposerKind::TextBox { size: None } };
            cv.composer = Some(Composer { page: cx.page, at: cx.to_user(p), kind, text: String::new(), focus: true });
            cv.select(None);
        }
        true
    }
}

/// Keeps the pen's samples from its press until egui calls it a drag, on the press's page
/// (`pressed_here`), at most [`LEAD_CAP`]; they go once the button is up or a gesture began.
fn gather_lead(cv: &mut CommentView, cx: &PageCx<'_>, pressed_here: bool) {
    if !cx.ptr.primary_down || cv.gesture.is_some() {
        cv.pen_lead.clear();
    } else if pressed_here && !cx.ptr.drag_started && cv.pen_lead.len() < LEAD_CAP {
        let room = LEAD_CAP - cv.pen_lead.len();
        cv.pen_lead.extend(cx.ptr.samples.iter().take(room).copied());
    }
}

/// The pen of a freehand stroke pressed at `o` (on screen) with `tool`: it starts there, at the
/// press's pressure, and goes on through the samples before the drag began (`lead`), adding
/// their points to `points`.
fn start_pen(cx: &PageCx<'_>, tool: CommentTool, page_rect: Rect, o: Pos2, lead: &[PenSample], points: &mut Vec<[f64; 2]>, now: f64) -> PenTrack {
    let mut track = PenTrack::new(now);
    let pressure = lead.first().or(cx.ptr.samples.first()).and_then(|s| s.pressure);
    let varies = cx.prefs.pen.varies(tool == CommentTool::FreehandHighlight);
    let first = track.feed(&[PenSample { pos: o, pressure }], now, &cx.prefs.pen, varies);
    track.widths = vec![first.first().map_or(1.0, |(_, w)| *w)];
    pen_points(cx, page_rect, &mut track, points, lead, now, varies);
    track
}

/// Feeds `samples` (on screen, held to `page_rect`) to the pen and adds the points it draws to
/// `points` (user space), each with its width in the pen's widths. A sample closer than
/// [`MIN_STEP`] to the last point adds none, but pressing harder there still widens it.
fn pen_points(cx: &PageCx<'_>, page_rect: Rect, track: &mut PenTrack, points: &mut Vec<[f64; 2]>, samples: &[PenSample], now: f64, varies: bool) {
    let samples: Vec<PenSample> = samples.iter().map(|s| PenSample { pos: clamp_to(page_rect, s.pos), pressure: s.pressure }).collect();
    for (at, width) in track.feed(&samples, now, &cx.prefs.pen, varies) {
        if points.last().is_none_or(|l| cx.to_screen(*l).distance(at) >= MIN_STEP) {
            points.push(cx.to_user(at));
            track.widths.push(width);
        } else if let Some(w) = track.widths.last_mut() {
            *w = w.max(width);
        }
    }
    track.widths.resize(points.len(), track.widths.last().copied().unwrap_or(1.0));
}

/// The most samples kept from a press until it is a drag.
const LEAD_CAP: usize = 256;

/// Whether `tool` draws a freehand stroke with the pen ([`super::pen`]): the pen, and the
/// highlighter unless it draws straight lines.
fn freehand(cx: &PageCx<'_>, tool: CommentTool) -> bool {
    match tool {
        CommentTool::Ink => true,
        CommentTool::FreehandHighlight => !cx.prefs.straight_marker,
        _ => false,
    }
}

/// This frame's pointer samples on the pages, or where the pointer is (`p`) when there are none.
fn frame_samples(cx: &PageCx<'_>, p: Pos2) -> Vec<PenSample> {
    if cx.ptr.samples.is_empty() { vec![PenSample { pos: p, pressure: None }] } else { cx.ptr.samples.clone() }
}

/// The pen at `p` (on screen) at time `now`, drawing `points` with `tool`: once it has rested
/// `secs` (Preferences ▸ Stylus) within [`HOLD_SLOP`], the stroke snaps to the shape it looks like (the
/// highlighter to a straight line only), and keeps it until it is released.
fn rest(hold: &mut Option<Hold>, tool: CommentTool, points: &[[f64; 2]], p: Pos2, now: f64, secs: f64) {
    match hold {
        Some(h) if h.snap.is_some() => {}
        Some(h) if h.at.distance(p) <= HOLD_SLOP => {
            if !h.tried && now - h.since >= secs {
                h.tried = true;
                h.snap = recognise(points).filter(|s| tool == CommentTool::Ink || matches!(s, Snap::Line { .. }));
            }
        }
        _ => *hold = Some(Hold { at: p, since: now, tried: false, snap: None }),
    }
}

/// Delete / Escape handling for comments (only while no text field has focus, and nothing is over
/// the pages).
pub(crate) fn keys(ctx: &egui::Context, keys: PageKeys, view: &mut DocView, info: &DocInfo, tool: &mut QuickTool, allowed: bool) {
    if ctx.egui_wants_keyboard_input() {
        return;
    }
    let cv = &mut view.comments;
    if keys.pressed(ctx, egui::Key::Escape) {
        // One step back per press: cancel the gesture, then deselect, then drop the tool (a
        // comment tool, or a Fill & Sign one: its Text tool would otherwise open a box at every
        // click with no way out by the keyboard).
        let had_selection = cv.selected.is_some();
        cv.clear_selection();
        let cancelled = cv.gesture.take().is_some() || had_selection;
        if !cancelled && matches!(tool, QuickTool::Comment(_) | QuickTool::Fill(_)) {
            *tool = QuickTool::Select;
        }
    }
    if allowed && cv.selected.is_some() && (keys.pressed(ctx, egui::Key::Delete) || keys.pressed(ctx, egui::Key::Backspace)) {
        view.pending_edit = delete_selected(cv, info);
    }
}

/// The edit that deletes every selected comment (one undo step for several), and clears the
/// selection. Later positions go first, so each deletion leaves the earlier ones where they are.
pub(crate) fn delete_selected(cv: &mut CommentView, info: &DocInfo) -> Option<Edit> {
    // A group's member picked on the page, with its group the selection alone, goes by itself, as
    // Acrobat deletes the member clicked ([`CommentView::target`]).
    let raw = if cv.also.is_empty() { cv.target().into_iter().collect() } else { cv.selection() };
    let mut keys: Vec<(usize, usize)> =
        raw.into_iter().filter(|(page, index)| info.annotations.iter().any(|a| a.page == *page && a.index == *index && !a.locked)).collect();
    cv.clear_selection();
    keys.sort_unstable_by(|a, b| b.cmp(a));
    keys.dedup();
    match keys.as_slice() {
        [] => None,
        [(page, index)] => Some(Edit::DeleteAnnotation { page: *page, index: *index }),
        _ => Some(Edit::Batch {
            label: tl!("Delete comments").to_owned(),
            edits: keys.into_iter().map(|(page, index)| Edit::DeleteAnnotation { page, index }).collect(),
        }),
    }
}

/// The arrow keys move the selected comment a screen pixel; with ⌘/Ctrl or Shift, ten. Up is up
/// on screen whatever the zoom, the page's rotation and the view's; the keys are taken before
/// the view scrolls or turns the page with them. Each press is one undo step. Text markup stays
/// with its text, and a locked comment where it is.
pub(crate) fn nudge_keys(ctx: &egui::Context, keys: PageKeys, view: &mut DocView, info: &DocInfo) {
    if ctx.egui_wants_keyboard_input() || view.pending_edit.is_some() {
        return;
    }
    let cv = &view.comments;
    if cv.gesture.is_some() || cv.composer.is_some() {
        return;
    }
    let Some((page, index)) = cv.selected else { return };
    let movable = info.annotations.iter().any(|a| a.page == page && a.index == index && !a.is_reply() && !on_text(a) && !a.locked);
    let (Some(xf), Some(p)) = (view.page_xform(page), info.pages.get(page)) else { return };
    if !movable {
        return;
    }
    use egui::Key;
    let mut step = egui::Vec2::ZERO;
    // Only an arrow pressed alone or with ⌘/Ctrl or Shift, judged by each press's own
    // modifiers. Alt+← / Alt+→ go back and forward through the view history in
    // `canvas::shortcuts` (#3632), and egui's key patterns would let an extra Alt through.
    // A Ctrl that isn't the command key (macOS) is left alone, as the patterns left it.
    keys.take_presses(ctx, |key, modifiers| {
        if modifiers.alt || (modifiers.ctrl && !modifiers.command) {
            return false;
        }
        let direction = match key {
            Key::ArrowLeft => vec2(-1.0, 0.0),
            Key::ArrowRight => vec2(1.0, 0.0),
            Key::ArrowUp => vec2(0.0, -1.0),
            Key::ArrowDown => vec2(0.0, 1.0),
            _ => return false,
        };
        step += direction * if modifiers.command || modifiers.shift { 10.0 } else { 1.0 };
        true
    });
    if step == egui::Vec2::ZERO {
        return;
    }
    // The step on screen, in user space: from the page's centre to `step` pixels away.
    let user = |s: Pos2| {
        let (vx, vy) = xf.screen_to_view(s);
        let u = p.view_to_user(vx, vy);
        [f64::from(u[0]), f64::from(u[1])]
    };
    let (a, b) = (user(xf.rect.center()), user(xf.rect.center() + step));
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    if dx.is_finite() && dy.is_finite() && (dx != 0.0 || dy != 0.0) {
        view.pending_edit = Some(Edit::MoveAnnotation { page, index, dx, dy });
    }
}

/// The pointer over point handle `i` of `selected`: a callout's knee moves along its knee line only
/// (see `callout_reshaped`), so it shows that direction; other points move freely.
fn point_cursor(selected: Option<&Annotation>, i: usize) -> egui::CursorIcon {
    let knee_side = selected.filter(|a| i == 1 && is_callout(a)).and_then(|a| {
        let (tb, knee) = (a.text_box?, a.points.get(1)?);
        Some(pdfcraft_engine::callout_side(tb.map(f64::from), [f64::from(knee[0]), f64::from(knee[1])]))
    });
    match knee_side {
        Some(side) if side.horizontal() => egui::CursorIcon::ResizeHorizontal,
        Some(_) => egui::CursorIcon::ResizeVertical,
        None => egui::CursorIcon::Crosshair,
    }
}
