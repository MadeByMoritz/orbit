// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Assembling render elements per output, frame callbacks and screenshots.

use std::time::Duration;

use crate::colour::draw::{solids, Target};
use crate::deco::theme::{colors, Look};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::texture::{TextureBuffer, TextureRenderElement};
use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::{
    default_primary_scanout_output_compare, AsRenderElements, Kind, RenderElementStates,
};
use smithay::backend::renderer::{
    Bind, Color32F, ExportMem, ImportAll, ImportMem, Offscreen, Renderer, RendererSuper, Texture,
};
use smithay::desktop::layer_map_for_output;
use smithay::desktop::utils::{
    send_frames_surface_tree, surface_presentation_feedback_flags_from_states,
    surface_primary_scanout_output, take_presentation_feedback_surface_tree,
    update_surface_primary_scanout_output, with_surfaces_surface_tree, OutputPresentationFeedback,
};
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::output::Output;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::compositor::with_states;
use smithay::wayland::fractional_scale::with_fractional_scale;
use smithay::wayland::shell::wlr_layer::Layer;

use crate::layout::{Mode, Rect};
use crate::state::Comp;
use crate::window::WindowExt;

smithay::backend::renderer::element::render_elements! {
    /// The pieces a window is drawn from.
    pub WindowPart<R> where R: ImportAll + ImportMem;
    Surface = WaylandSurfaceRenderElement<R>,
    Memory = MemoryRenderBufferRenderElement<R>,
}

smithay::backend::renderer::element::render_elements! {
    pub OutputElement<R> where R: ImportAll + ImportMem;
    Surface = WaylandSurfaceRenderElement<R>,
    Memory = MemoryRenderBufferRenderElement<R>,
    Solid = SolidColorRenderElement,
    Transformed = RelocateRenderElement<RescaleRenderElement<WindowPart<R>>>,
    Texture = TextureRenderElement<<R as RendererSuper>::TextureId>,
}

/// A piece of another output's picture on an output that mirrors it.
pub type MirrorElement<R> =
    CropRenderElement<RelocateRenderElement<RescaleRenderElement<OutputElement<R>>>>;

/// The picture of `source`, resized to fit into the output that mirrors it;
/// `fit` is what [`Comp::mirror_fit`] says about that output.
pub fn mirror_elements<R>(
    comp: &mut Comp,
    renderer: &mut R,
    fit: &(Output, f64, (i32, i32)),
    with_cursor: bool,
    target: &Target,
) -> Vec<MirrorElement<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let (source, factor, offset) = fit;
    let scale = output_scale(source);
    let size = output_physical_size(source).to_f64().upscale(*factor);
    // Windows reaching over the edge of the source stay out of the margins.
    let area = Rectangle::new((*offset).into(), size.to_i32_round());
    let mut pieces = output_elements(comp, renderer, source, with_cursor);
    solids(&mut pieces, target);
    pieces
        .into_iter()
        .filter_map(|e| {
            let sized = RescaleRenderElement::from_element(e, Point::from((0, 0)), *factor);
            let placed = RelocateRenderElement::from_element(sized, *offset, Relocate::Relative);
            CropRenderElement::from_element(placed, scale, area)
        })
        .collect()
}

/// Colour behind everything, visible only before the background loads.
pub fn clear_color() -> Color32F {
    let [r, g, b, a] = colors::INK.to_premultiplied_f32();
    Color32F::new(r, g, b, a)
}

fn output_scale(output: &Output) -> f64 {
    output.current_scale().fractional_scale()
}

/// Physical size of an output in its current mode, after transform.
pub fn output_physical_size(output: &Output) -> Size<i32, Physical> {
    output
        .current_mode()
        .map(|m| output.current_transform().transform_size(m.size))
        .unwrap_or_default()
}

/// Everything visible on `output`, front to back.
pub fn output_elements<R>(
    comp: &mut Comp,
    renderer: &mut R,
    output: &Output,
    with_cursor: bool,
) -> Vec<OutputElement<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let mut elements: Vec<OutputElement<R>> = Vec::new();
    let Some(out_geo) = comp.space.output_geometry(output) else {
        return elements;
    };
    let scale = output_scale(output);
    let s = Scale::from(scale);
    let name = output.name();

    if with_cursor {
        elements.extend(cursor_elements(comp, renderer, output, out_geo.loc));
    }
    // What is being dragged between clients follows the pointer.
    if comp.dnd_icon.as_ref().is_some_and(|s| !s.is_alive()) {
        comp.dnd_icon = None;
    }
    if let Some(icon) = &comp.dnd_icon {
        let pos = comp.pointer_location();
        if out_geo.to_f64().contains(pos) {
            let loc = (pos - out_geo.loc.to_f64())
                .to_physical(scale)
                .to_i32_round();
            elements.extend(render_elements_from_surface_tree(
                renderer,
                icon,
                loc,
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }
    }

    // The light of a flash lies over everything, also over the lock screen.
    if let Some(light) = comp.flash_light() {
        comp.helpers
            .flash_buffer
            .update(out_geo.size, Color32F::new(1.0, 1.0, 1.0, 1.0));
        elements.push(OutputElement::Solid(SolidColorRenderElement::from_buffer(
            &comp.helpers.flash_buffer,
            Point::<i32, Physical>::from((0, 0)),
            s,
            light,
            Kind::Unspecified,
        )));
    }

    // Area selection for a screenshot: darken everything but the area.
    if comp
        .screenshots
        .selection
        .as_ref()
        .is_some_and(|sel| sel.output == name)
    {
        selection_elements(comp, renderer, out_geo, scale, &mut elements);
    }

    // Locked: the lock surface of this output on black, nothing else.
    if comp.lock.is_locked() {
        if let Some(surface) = comp.lock.surface(&name) {
            elements.extend(render_elements_from_surface_tree(
                renderer,
                surface.wl_surface(),
                Point::<i32, Physical>::from((0, 0)),
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }
        let buffer = comp.lock_backdrops.entry(name.clone()).or_default();
        buffer.update(out_geo.size, Color32F::new(0.0, 0.0, 0.0, 1.0));
        elements.push(OutputElement::Solid(SolidColorRenderElement::from_buffer(
            buffer,
            Point::<i32, Physical>::from((0, 0)),
            s,
            1.0,
            Kind::Unspecified,
        )));
        return elements;
    }

    let fullscreen = comp
        .workspaces
        .get(&name)
        .and_then(|ws| ws.active().fullscreen_window())
        .is_some();

    // Layer shell: overlay and top lie above windows (top only without a
    // fullscreen window).
    {
        let map = layer_map_for_output(output);
        let mut upper: Vec<Layer> = vec![Layer::Overlay];
        if !fullscreen {
            upper.push(Layer::Top);
        }
        for layer_kind in upper {
            for layer in map.layers_on(layer_kind).rev() {
                if let Some(geo) = map.layer_geometry(layer) {
                    let loc = geo.loc.to_physical_precise_round(scale);
                    elements.extend(AsRenderElements::<R>::render_elements::<OutputElement<R>>(
                        layer, renderer, loc, s, 1.0,
                    ));
                }
            }
        }
    }

    // Unmanaged X11 windows (menus, tooltips) sit above all windows.
    for w in comp.x11_overrides.iter().rev() {
        let Some(loc) = comp.space.element_location(w) else {
            continue;
        };
        let loc = (loc - w.geometry().loc - out_geo.loc).to_physical_precise_round(scale);
        elements.extend(AsRenderElements::<R>::render_elements::<OutputElement<R>>(
            w, renderer, loc, s, 1.0,
        ));
    }

    // Closing windows fade out above everything else.
    let closing: Vec<(Rect, f64, usize)> = comp
        .closing
        .iter()
        .enumerate()
        .filter(|(_, c)| c.output == name)
        .map(|(i, c)| (c.frame, c.anim.progress(), i))
        .collect();
    for (frame, t, index) in closing {
        let Some(buffer) = comp
            .closing
            .get(index)
            .and_then(|c| c.snapshot.downcast_ref::<TextureBuffer<R::TextureId>>())
        else {
            continue;
        };
        let k = 1.0 - 0.06 * t;
        let w = (f64::from(frame.w) * k).round() as i32;
        let h = (f64::from(frame.h) * k).round() as i32;
        let r = frame.centered_on(w, h);
        let loc = Point::<i32, Logical>::from((r.x - out_geo.loc.x, r.y - out_geo.loc.y))
            .to_f64()
            .to_physical(scale);
        elements.push(OutputElement::Texture(
            TextureRenderElement::from_texture_buffer(
                loc,
                buffer,
                Some((1.0 - t) as f32),
                None,
                Some(Size::from((r.w, r.h))),
                Kind::Unspecified,
            ),
        ));
    }

    // Where a dragged window would land.
    if let Some((preview_output, rect)) = comp.drop_preview.clone() {
        if preview_output == name {
            let [r, g, b, a] = Look::of(&comp.settings.desktop)
                .accent
                .with_alpha(70)
                .to_premultiplied_f32();
            comp.preview_buffer
                .update((rect.w, rect.h), Color32F::new(r, g, b, a));
            let loc = Point::<i32, Logical>::from((rect.x - out_geo.loc.x, rect.y - out_geo.loc.y))
                .to_physical_precise_round(scale);
            elements.push(OutputElement::Solid(SolidColorRenderElement::from_buffer(
                &comp.preview_buffer,
                loc,
                s,
                1.0,
                Kind::Unspecified,
            )));
        }
    }

    // Windows, topmost first. During a desktop switch the old desktop
    // slides out while the new one slides in.
    let slide = comp
        .slides
        .get(&name)
        .copied()
        .filter(|sl| !sl.anim.finished());
    let (old_dx, new_dx) = slide.map(|sl| sl.offsets(out_geo.size.w)).unwrap_or((0, 0));
    let mut desktops: Vec<(Option<usize>, i32)> = vec![(None, new_dx)];
    if let Some(sl) = slide {
        desktops.push((Some(sl.from), old_dx));
    }
    for (desktop, dx) in desktops {
        for (id, rect, mode) in comp.placements_of(&name, desktop).into_iter().rev() {
            window_elements(
                comp,
                renderer,
                id,
                rect,
                mode,
                out_geo.loc,
                dx,
                scale,
                &mut elements,
            );
        }
    }

    // Tiled windows sit on a dark scrim: the thin gaps between them show a
    // calm, even line instead of slivers of the background picture.
    let tiled = comp
        .visible_placements(&name)
        .iter()
        .any(|(_, mode)| *mode == Mode::Tiled);
    if tiled {
        if let Some(work) = comp.work_area(output) {
            let buffer = comp.scrims.entry(name.clone()).or_default();
            let [r, g, b, a] = colors::INK.with_alpha(230).to_premultiplied_f32();
            buffer.update((work.w, work.h), Color32F::new(r, g, b, a));
            let loc = Point::<i32, Logical>::from((work.x - out_geo.loc.x, work.y - out_geo.loc.y))
                .to_physical_precise_round(scale);
            elements.push(OutputElement::Solid(SolidColorRenderElement::from_buffer(
                buffer,
                loc,
                s,
                1.0,
                Kind::Unspecified,
            )));
        }
    }

    {
        let map = layer_map_for_output(output);
        for layer_kind in [Layer::Bottom, Layer::Background] {
            for layer in map.layers_on(layer_kind).rev() {
                if let Some(geo) = map.layer_geometry(layer) {
                    let loc = geo.loc.to_physical_precise_round(scale);
                    elements.extend(AsRenderElements::<R>::render_elements::<OutputElement<R>>(
                        layer, renderer, loc, s, 1.0,
                    ));
                }
            }
        }
    }

    let phys = output_physical_size(output);
    // A new picture fades in: the old one lies above it and gets clearer.
    if let Some((buffer, pixels, alpha)) = comp.background.fading(&name) {
        if let Some(el) = crate::decoration::stretched(
            renderer,
            (0.0, 0.0).into(),
            &buffer,
            pixels,
            out_geo.size,
            alpha,
        ) {
            elements.push(OutputElement::Memory(el));
        }
    }
    if let Some((buffer, pixels)) = comp
        .background
        .buffer(&name, (phys.w.max(0) as u32, phys.h.max(0) as u32))
    {
        if let Some(el) = crate::decoration::stretched(
            renderer,
            (0.0, 0.0).into(),
            &buffer,
            pixels,
            out_geo.size,
            1.0,
        ) {
            elements.push(OutputElement::Memory(el));
        }
    }
    elements
}

/// Dimming, frame and size label of a running area selection.
fn selection_elements<R>(
    comp: &mut Comp,
    renderer: &mut R,
    out_geo: Rectangle<i32, Logical>,
    scale: f64,
    out: &mut Vec<OutputElement<R>>,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    use crate::deco::text::FontSpec;
    let Some(sel) = comp.screenshots.selection.clone() else {
        return;
    };
    let full = Rect::new(out_geo.loc.x, out_geo.loc.y, out_geo.size.w, out_geo.size.h);
    let area = sel.rect().map(|r| {
        // Only the part on this output.
        let x0 = r.x.max(full.x);
        let y0 = r.y.max(full.y);
        let x1 = r.right().min(full.right());
        let y1 = r.bottom().min(full.bottom());
        Rect::new(x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
    });
    let shade = [0.0, 0.0, 0.0, 0.45];
    let [pr, pg, pb, pa] = Look::of(&comp.settings.desktop)
        .accent
        .to_premultiplied_f32();
    let mut pieces: Vec<(Rect, [f32; 4])> = Vec::new();
    match area {
        None => pieces.push((full, shade)),
        Some(a) => {
            pieces.push((Rect::new(full.x, full.y, full.w, a.y - full.y), shade));
            pieces.push((
                Rect::new(full.x, a.bottom(), full.w, full.bottom() - a.bottom()),
                shade,
            ));
            pieces.push((Rect::new(full.x, a.y, a.x - full.x, a.h), shade));
            pieces.push((
                Rect::new(a.right(), a.y, full.right() - a.right(), a.h),
                shade,
            ));
            let line = [pr, pg, pb, pa];
            pieces.push((Rect::new(a.x - 1, a.y - 1, a.w + 2, 1), line));
            pieces.push((Rect::new(a.x - 1, a.bottom(), a.w + 2, 1), line));
            pieces.push((Rect::new(a.x - 1, a.y, 1, a.h), line));
            pieces.push((Rect::new(a.right(), a.y, 1, a.h), line));
        }
    }
    // Size label next to the area, in physical pixels like the picture.
    if let Some(a) = area {
        let text = format!(
            "{} × {}",
            (f64::from(a.w) * scale).round() as i32,
            (f64::from(a.h) * scale).round() as i32
        );
        let font = FontSpec::semibold(14.0);
        let stale = comp
            .screenshots
            .label
            .as_ref()
            .is_none_or(|(t, _)| *t != text);
        if stale {
            let width = comp.text.measure(&text, font).ceil() as i32 + 12;
            let height = font.line_height() as i32 + 6;
            let s = scale.ceil().max(1.0) as f32;
            if let Some(mut pixmap) = crate::deco::paint::pixmap_for(width, height, s) {
                crate::deco::paint::fill_rect(
                    &mut pixmap,
                    0.0,
                    0.0,
                    width as f32,
                    height as f32,
                    colors::INK.with_alpha(220),
                    s,
                );
                comp.text.draw_line(
                    &mut pixmap,
                    &text,
                    6.0,
                    3.0,
                    width as f32,
                    font,
                    colors::WHITE,
                    s,
                );
                let buffer = crate::decoration::pixmap_to_buffer_scaled(&pixmap, s as i32, false);
                comp.screenshots.label = Some((text, buffer));
            }
        }
        if let Some((_, buffer)) = &comp.screenshots.label {
            let below = a.bottom() + 6;
            let y = if below + 24 < full.bottom() {
                below
            } else {
                a.y - 30
            };
            let loc = Point::<i32, Logical>::from((a.x - full.x, y.max(full.y) - full.y))
                .to_f64()
                .to_physical(scale);
            if let Ok(el) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                loc,
                buffer,
                None,
                None,
                None,
                Kind::Unspecified,
            ) {
                out.push(OutputElement::Memory(el));
            }
        }
    }
    let s = Scale::from(scale);
    while comp.screenshots.overlay.len() < pieces.len() {
        comp.screenshots.overlay.push(Default::default());
    }
    for (i, (rect, [r, g, b, a])) in pieces.into_iter().enumerate() {
        if rect.w <= 0 || rect.h <= 0 {
            continue;
        }
        let Some(buffer) = comp.screenshots.overlay.get_mut(i) else {
            continue;
        };
        buffer.update((rect.w, rect.h), Color32F::new(r, g, b, a));
        let loc = Point::<i32, Logical>::from((rect.x - full.x, rect.y - full.y))
            .to_physical_precise_round(scale);
        out.push(OutputElement::Solid(SolidColorRenderElement::from_buffer(
            buffer,
            loc,
            s,
            1.0,
            Kind::Unspecified,
        )));
    }
}

/// Elements of one window at its frame `rect`, moved by `dx` and shaped by
/// a running open or move animation.
#[allow(clippy::too_many_arguments)]
fn window_elements<R>(
    comp: &mut Comp,
    renderer: &mut R,
    id: crate::state::WinId,
    rect: Rect,
    mode: Mode,
    out_loc: Point<i32, Logical>,
    dx: i32,
    scale: f64,
    out: &mut Vec<OutputElement<R>>,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let Some(info) = comp.windows.get(&id) else {
        return;
    };
    // Nothing is drawn before the client's first buffer: an empty frame
    // would flash at a size the window never takes.
    if !info.mapped {
        return;
    }
    let ssd = info.window.wants_ssd() && mode != Mode::Fullscreen;
    // Draw at the size the client really committed.
    let (rect, client) = info.display(rect, mode);
    let (mut shown, alpha) = match info.anim {
        Some(a) if !a.finished() => a.apply(rect),
        _ => (rect, 1.0),
    };
    let content_alpha = alpha * comp.opacity_of(id);
    shown.x += dx;

    let mut parts: Vec<WindowPart<R>> = Vec::new();
    let geo = info.window.geometry();
    let loc: Point<i32, Logical> =
        Point::from((client.x - out_loc.x, client.y - out_loc.y)) - geo.loc;
    parts.extend(AsRenderElements::<R>::render_elements::<WindowPart<R>>(
        &info.window,
        renderer,
        loc.to_physical_precise_round(scale),
        Scale::from(scale),
        content_alpha,
    ));
    if ssd {
        let origin = Point::from((rect.x - out_loc.x, rect.y - out_loc.y));
        parts.extend(
            info.decoration
                .elements(renderer, origin, rect.h, scale, alpha)
                .into_iter()
                .map(WindowPart::Memory),
        );
    }

    if shown == rect {
        out.extend(parts.into_iter().map(|p| match p {
            WindowPart::Surface(e) => OutputElement::Surface(e),
            WindowPart::Memory(e) => OutputElement::Memory(e),
            WindowPart::_GenericCatcher(never) => match never {},
        }));
        return;
    }
    let factor = Scale::from((
        f64::from(shown.w.max(1)) / f64::from(rect.w.max(1)),
        f64::from(shown.h.max(1)) / f64::from(rect.h.max(1)),
    ));
    let origin = Point::<i32, Logical>::from((rect.x - out_loc.x, rect.y - out_loc.y))
        .to_physical_precise_round(scale);
    let offset = Point::<i32, Logical>::from((shown.x - rect.x, shown.y - rect.y))
        .to_physical_precise_round(scale);
    out.extend(parts.into_iter().map(|p| {
        OutputElement::Transformed(RelocateRenderElement::from_element(
            RescaleRenderElement::from_element(p, origin, factor),
            offset,
            Relocate::Relative,
        ))
    }));
}

fn cursor_elements<R>(
    comp: &mut Comp,
    renderer: &mut R,
    output: &Output,
    out_loc: Point<i32, Logical>,
) -> Vec<OutputElement<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let pos = comp.pointer_location();
    let Some(geo) = comp.space.output_geometry(output) else {
        return Vec::new();
    };
    if !geo.to_f64().contains(pos) {
        return Vec::new();
    }
    let scale = output_scale(output);
    let rel = pos - out_loc.to_f64();
    if let CursorImageStatus::Surface(surface) = &comp.cursor_status {
        if !surface.is_alive() {
            comp.cursor_status = CursorImageStatus::default_named();
        }
    }
    match &comp.cursor_status {
        CursorImageStatus::Hidden => Vec::new(),
        CursorImageStatus::Surface(surface) => {
            let hotspot = with_states(surface, |states| {
                states
                    .data_map
                    .get::<CursorImageSurfaceData>()
                    .and_then(|d| d.lock().ok().map(|a| a.hotspot))
                    .unwrap_or_default()
            });
            let loc = (rel - hotspot.to_f64()).to_physical(scale).to_i32_round();
            render_elements_from_surface_tree(renderer, surface, loc, scale, 1.0, Kind::Cursor)
        }
        CursorImageStatus::Named(icon) => {
            let image = comp.cursor.image(*icon, scale.ceil() as i32);
            let loc = (rel - image.hotspot.to_f64()).to_physical(scale);
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                loc,
                &image.buffer,
                None,
                None,
                None,
                Kind::Cursor,
            )
            .map(|e| vec![OutputElement::Memory(e)])
            .unwrap_or_default()
        }
    }
}

/// Commit counter of a surface up to which its shm content was counted as
/// uploaded, kept in the surface's data map.
struct CountedUpload(std::sync::Mutex<Option<smithay::backend::renderer::utils::CommitCounter>>);

/// Bytes of shm pixel data the next import of this surface reads: the
/// damage since the last import.
fn pending_upload_bytes(states: &smithay::wayland::compositor::SurfaceData) -> u64 {
    use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
    use smithay::backend::renderer::{buffer_type, BufferType};
    let Some(state) = states.data_map.get::<RendererSurfaceStateUserData>() else {
        return 0;
    };
    let Ok(state) = state.lock() else {
        return 0;
    };
    if !state
        .buffer()
        .is_some_and(|b| matches!(buffer_type(b), Some(BufferType::Shm)))
    {
        return 0;
    }
    let counted = states
        .data_map
        .get_or_insert_threadsafe(|| CountedUpload(std::sync::Mutex::new(None)));
    let Ok(mut counted) = counted.0.lock() else {
        return 0;
    };
    let bytes = state
        .damage_since(*counted)
        .iter()
        .map(|r| r.size.w.max(0) as u64 * r.size.h.max(0) as u64 * 4)
        .sum();
    *counted = Some(state.current_commit());
    bytes
}

/// Import the buffers a commit brought to `surface` and its subsurfaces.
/// Shm content is copied into its texture here (only the damaged parts),
/// GPU buffers are only wrapped.
pub fn import_committed<R>(
    renderer: &mut R,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
) where
    R: Renderer + ImportAll,
    R::TextureId: 'static,
{
    use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};
    let mut bytes = 0;
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| bytes += pending_upload_bytes(states),
        |_, _, _| true,
    );
    crate::perf::note_upload(bytes);
    if let Err(e) = smithay::backend::renderer::utils::import_surface_tree(renderer, surface) {
        tracing::debug!("early buffer import failed: {e:?}");
    }
}

/// After rendering: frame callbacks, scan-out bookkeeping and preferred
/// fractional scales for everything on `output`.
pub fn post_repaint(comp: &mut Comp, output: &Output, states: Option<&RenderElementStates>) {
    comp.captures_after(output);
    let time = comp.clock.now();
    let throttle = Some(Duration::from_secs(1));
    let scale = output.current_scale().fractional_scale();
    let update = |surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
                  data: &smithay::wayland::compositor::SurfaceData| {
        if let Some(states) = states {
            update_surface_primary_scanout_output(
                surface,
                output,
                data,
                None,
                states,
                default_primary_scanout_output_compare,
            );
        }
        if surface_primary_scanout_output(surface, data).as_ref() == Some(output) {
            with_fractional_scale(data, |fs| fs.set_preferred_scale(scale));
        }
    };

    for window in comp.space.elements() {
        if comp.space.outputs_for_element(window).contains(output) {
            window.with_surfaces(|s, d| update(s, d));
            window.send_frame(output, time, throttle, surface_primary_scanout_output);
        }
    }
    // A fullscreen window is asked for buffers the display can show
    // directly; everything else for buffers that are cheap to composite.
    if let Some(global) = &comp.dmabuf {
        let name = output.name();
        let fullscreen = comp
            .workspaces
            .get(&name)
            .and_then(|ws| ws.active().fullscreen_window())
            .filter(|_| !comp.lock.is_locked());
        for (id, info) in comp.windows.iter().filter(|(_, i)| i.output == name) {
            let preference = if fullscreen == Some(*id) {
                crate::dmabuf::Preference::Scanout
            } else {
                crate::dmabuf::Preference::Render
            };
            info.window
                .with_surfaces(|s, d| global.prefer(s, d, preference));
        }
    }
    let map = layer_map_for_output(output);
    for layer in map.layers() {
        layer.with_surfaces(|s, d| update(s, d));
        layer.send_frame(output, time, throttle, surface_primary_scanout_output);
    }
    drop(map);
    if let Some(lock) = comp.lock.surface(&output.name()) {
        with_surfaces_surface_tree(lock.wl_surface(), |s, d| update(s, d));
        send_frames_surface_tree(
            lock.wl_surface(),
            output,
            time,
            throttle,
            surface_primary_scanout_output,
        );
    }
    if let Some(icon) = &comp.dnd_icon {
        send_frames_surface_tree(icon, output, time, throttle, |_, _| Some(output.clone()));
    }
    if let CursorImageStatus::Surface(surface) = &comp.cursor_status {
        with_surfaces_surface_tree(surface, |s, d| update(s, d));
        send_frames_surface_tree(
            surface,
            output,
            time,
            throttle,
            surface_primary_scanout_output,
        );
    }
}

/// Presentation feedback for everything shown on `output`.
pub fn presentation_feedback(
    comp: &Comp,
    output: &Output,
    states: &RenderElementStates,
) -> OutputPresentationFeedback {
    let mut feedback = OutputPresentationFeedback::new(output);
    for window in comp.space.elements() {
        if comp.space.outputs_for_element(window).contains(output) {
            window.take_presentation_feedback(
                &mut feedback,
                surface_primary_scanout_output,
                |surface, _| surface_presentation_feedback_flags_from_states(surface, None, states),
            );
        }
    }
    let map = layer_map_for_output(output);
    for layer in map.layers() {
        layer.take_presentation_feedback(
            &mut feedback,
            surface_primary_scanout_output,
            |surface, _| surface_presentation_feedback_flags_from_states(surface, None, states),
        );
    }
    drop(map);
    if let CursorImageStatus::Surface(surface) = &comp.cursor_status {
        take_presentation_feedback_surface_tree(
            surface,
            &mut feedback,
            surface_primary_scanout_output,
            |surface, _| surface_presentation_feedback_flags_from_states(surface, None, states),
        );
    }
    feedback
}

/// Render `elements` offscreen and read back RGBA8 pixels.
pub fn capture<R, T>(
    renderer: &mut R,
    size: Size<i32, Physical>,
    scale: f64,
    elements: &[impl smithay::backend::renderer::element::RenderElement<R>],
) -> Result<Vec<u8>, String>
where
    R: Renderer + ImportAll + ImportMem + Offscreen<T> + Bind<T> + ExportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    painted(renderer, size, scale, elements).map(|(pixels, _)| pixels)
}

/// The same, with what became of every element: for a picture that goes on
/// to a screen (of a graphics card that does not render) and whose windows
/// want to know when they were shown.
pub fn painted<R, T>(
    renderer: &mut R,
    size: Size<i32, Physical>,
    scale: f64,
    elements: &[impl smithay::backend::renderer::element::RenderElement<R>],
) -> Result<(Vec<u8>, RenderElementStates), String>
where
    R: Renderer + ImportAll + ImportMem + Offscreen<T> + Bind<T> + ExportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    if size.w <= 0 || size.h <= 0 {
        return Err("output has no size".into());
    }
    let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);
    let mut target = renderer
        .create_buffer(Fourcc::Abgr8888, buffer_size)
        .map_err(|e| format!("cannot create offscreen buffer: {e}"))?;
    let mut framebuffer = renderer
        .bind(&mut target)
        .map_err(|e| format!("cannot bind offscreen buffer: {e}"))?;
    let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
    let states = tracker
        .render_output(renderer, &mut framebuffer, 0, elements, clear_color())
        .map_err(|e| format!("rendering failed: {e:?}"))?
        .states;
    let mapping = renderer
        .copy_framebuffer(
            &framebuffer,
            Rectangle::from_size(buffer_size),
            Fourcc::Abgr8888,
        )
        .map_err(|e| format!("cannot read back pixels: {e}"))?;
    let data = renderer
        .map_texture(&mapping)
        .map_err(|e| format!("cannot map pixels: {e}"))?;
    Ok((data.to_vec(), states))
}

/// Render `elements` into a GPU buffer of a client and wait until it is
/// complete.
pub fn paint_into<R>(
    renderer: &mut R,
    target: &mut Dmabuf,
    size: Size<i32, Physical>,
    scale: f64,
    elements: &[OutputElement<R>],
) -> Result<(), String>
where
    R: Renderer + ImportAll + ImportMem + Bind<Dmabuf>,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let mut framebuffer = renderer
        .bind(target)
        .map_err(|e| format!("cannot render into the buffer: {e}"))?;
    let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
    let result = tracker
        .render_output(renderer, &mut framebuffer, 0, elements, clear_color())
        .map_err(|e| format!("rendering failed: {e:?}"))?;
    result
        .sync
        .wait()
        .map_err(|_| "waiting for the GPU was interrupted".to_owned())
}

/// Size of a window with its frame in pixels of its screen, and the scale
/// of that screen.
pub fn window_size(comp: &Comp, id: crate::state::WinId) -> Option<(Size<i32, Physical>, f64)> {
    let info = comp.windows.get(&id)?;
    let (rect, _, mode) = info.frame?;
    let (frame, _) = info.display(rect, mode);
    let scale = comp
        .output_by_name(&info.output)
        .map_or(1.0, |o| o.current_scale().fractional_scale());
    let size = Size::<i32, Logical>::from((frame.w, frame.h)).to_physical_precise_ceil(scale);
    (size.w > 0 && size.h > 0).then_some((size, scale))
}

/// A window with its frame alone, whatever lies over it.
pub fn window_alone<R>(
    comp: &mut Comp,
    renderer: &mut R,
    id: crate::state::WinId,
) -> Vec<OutputElement<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let mut elements = Vec::new();
    let Some(info) = comp.windows.get(&id) else {
        return elements;
    };
    let Some((rect, _, mode)) = info.frame else {
        return elements;
    };
    let (frame, _) = info.display(rect, mode);
    let scale = comp
        .output_by_name(&info.output)
        .map_or(1.0, |o| o.current_scale().fractional_scale());
    window_elements(
        comp,
        renderer,
        id,
        rect,
        mode,
        Point::from((frame.x, frame.y)),
        0,
        scale,
        &mut elements,
    );
    elements
}

/// Read back a window with its frame as RGBA8 pixels.
pub fn capture_window<R, T>(
    comp: &mut Comp,
    renderer: &mut R,
    id: crate::state::WinId,
) -> Result<(u32, u32, Vec<u8>), String>
where
    R: Renderer + ImportAll + ImportMem + Offscreen<T> + Bind<T> + ExportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let (size, scale) = window_size(comp, id).ok_or("the window is not shown")?;
    let elements = window_alone(comp, renderer, id);
    let pixels = capture(renderer, size, scale, &elements)?;
    Ok((size.w as u32, size.h as u32, pixels))
}

/// Render a window (frame and content) into a texture, for the fade-out
/// after it closed.
/// `O` is the offscreen image type of the renderer; it becomes a texture
/// (the same type with GLES, a wrapped image with Pixman).
pub fn snapshot_window<R, O>(
    comp: &mut Comp,
    renderer: &mut R,
    id: crate::state::WinId,
) -> Option<(String, Rect, TextureBuffer<R::TextureId>)>
where
    R: Renderer + ImportAll + ImportMem + Offscreen<O> + Bind<O>,
    R::TextureId: Texture + Send + Clone + From<O> + 'static,
{
    let info = comp.windows.get_mut(&id)?;
    let (frame, _, mode) = info.frame?;
    info.anim = None;
    let output_name = info.output.clone();
    let scale = comp
        .output_by_name(&output_name)
        .map(|o| o.current_scale().fractional_scale())
        .unwrap_or(1.0);
    let size = Size::<i32, Logical>::from((frame.w, frame.h)).to_physical_precise_ceil(scale);
    if size.w <= 0 || size.h <= 0 {
        return None;
    }
    let mut elements: Vec<OutputElement<R>> = Vec::new();
    window_elements(
        comp,
        renderer,
        id,
        frame,
        mode,
        Point::from((frame.x, frame.y)),
        0,
        scale,
        &mut elements,
    );
    let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);
    let mut texture: O = renderer.create_buffer(Fourcc::Abgr8888, buffer_size).ok()?;
    {
        let mut fb = renderer.bind(&mut texture).ok()?;
        let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        tracker
            .render_output(
                renderer,
                &mut fb,
                0,
                &elements,
                Color32F::new(0.0, 0.0, 0.0, 0.0),
            )
            .ok()?;
    }
    Some((
        output_name,
        frame,
        TextureBuffer::from_texture(renderer, texture.into(), 1, Transform::Normal, None),
    ))
}

/// Encode RGBA8 pixels as an opaque PNG.
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        // Screenshots are opaque; force alpha so viewers do not show holes
        // where a client left its buffer translucent.
        let mut data = rgba.to_vec();
        for px in data.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        writer.write_image_data(&data).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Write RGBA8 pixels as PNG.
pub fn write_png(
    path: &std::path::Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let data = encode_png(width, height, rgba)?;
    std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}
