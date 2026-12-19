//! A stacked area chart: each band (the processor, the graphics, the memory…) drawn on top of the ones below it, so
//! the outline is the total and each band's height is its share. Built as the sparkline is: the curves are laid out
//! once per sample (or when the chart is resized) and kept; a frame only moves them sideways as the chart flows.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::*;

use super::flow::Drawing;
use super::monotone::{Segment, monotone};

/// The bands' values, bottom band first, each oldest first and all of one length.
#[derive(Debug, PartialEq)]
pub struct Stacked {
    pub bands: Vec<Vec<f32>>,
    /// The top of the scale.
    pub max: f32,
    /// How many seconds the chart's width holds, and how many seconds each value stands for (see `Series`).
    pub span: usize,
    pub bucket: usize,
}

impl Stacked {
    /// Each point's total: the outline, and what the tooltip names.
    pub fn totals(&self) -> Vec<f32> {
        let n = self.bands.iter().map(Vec::len).min().unwrap_or(0);
        (0..n).map(|i| self.bands.iter().map(|b| clean(b[i])).sum()).collect()
    }
}

fn clean(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

/// `bands` thinned to at most `width` points each by averaging buckets counted from the newest point (as
/// `perf::decimated` counts them, so a new second does not shift every boundary). The mean, not the peak: a stack of
/// each band's own peak would add up to more than the machine ever drew.
pub fn decimated(bands: &[Vec<f32>], width: usize) -> (Vec<Vec<f32>>, usize) {
    let n = bands.iter().map(Vec::len).min().unwrap_or(0);
    let width = width.max(2);
    if n <= width {
        return (bands.iter().map(|b| b[b.len() - n..].to_vec()).collect(), 1);
    }
    let bucket = n.div_ceil(width);
    let out = bands
        .iter()
        .map(|b| {
            let b = &b[b.len() - n..];
            let mut v: Vec<f32> = b.rchunks(bucket).map(|c| c.iter().copied().map(clean).sum::<f32>() / c.len() as f32).collect();
            v.reverse();
            v
        })
        .collect();
    (out, bucket)
}

/// One band's upper edge: its points and the curve through them.
type Edge = (Vec<(f32, f32)>, Vec<Segment>);

/// The laid out bands of one chart, kept between frames.
#[derive(Clone, Default)]
pub struct StackCache(Rc<RefCell<Option<Built>>>);

struct Built {
    data: Arc<Stacked>,
    size: (f32, f32),
    step: f32,
    /// Each band's upper edge (the running total up to it), as points and the curve through them; the lowest band's
    /// lower edge is the chart's bottom.
    edges: Vec<Edge>,
    bottom: f32,
}

/// Fills its parent: the bands in `colors` (bottom band first) with the total's outline in `outline`.
pub fn stacked(data: Arc<Stacked>, colors: Vec<Hsla>, outline: Hsla, drawing: Drawing, cache: StackCache) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| paint(&data, &colors, outline, &drawing, &cache, bounds, window))
        },
    )
    .size_full()
}

fn build(data: &Arc<Stacked>, (w, full_h): (f32, f32)) -> Option<Built> {
    let n = data.bands.iter().map(Vec::len).min().unwrap_or(0);
    if n < 2 || data.max <= 0.0 || !data.max.is_finite() || w <= 0.0 || full_h <= 2.0 || data.bands.is_empty() {
        return None;
    }
    let inset = 1.0;
    let h = full_h - 2.0 * inset;
    let bottom = inset + h;
    let span = data.span.max(2);
    let bucket = data.bucket.max(1);
    let step = w / (span - 1) as f32;
    let x = |i: usize| w - w * bucket as f32 / (span - 1) as f32 * (n - 1 - i) as f32;
    let mut running = vec![0.0f32; n];
    let mut edges = Vec::with_capacity(data.bands.len());
    for band in &data.bands {
        let band = &band[band.len() - n..];
        for (r, v) in running.iter_mut().zip(band) {
            *r += clean(*v);
        }
        let points: Vec<(f32, f32)> =
            running.iter().enumerate().map(|(i, r)| (x(i), bottom - h * (r / data.max).clamp(0.0, 1.0))).collect();
        let segments = monotone(&points);
        edges.push((points, segments));
    }
    Some(Built { data: data.clone(), size: (w, full_h), step, edges, bottom })
}

fn paint(data: &Arc<Stacked>, colors: &[Hsla], outline: Hsla, drawing: &Drawing, cache: &StackCache, bounds: Bounds<Pixels>, window: &mut Window) {
    let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let mut slot = cache.0.borrow_mut();
    if !slot.as_ref().is_some_and(|b| Arc::ptr_eq(&b.data, data) && b.size == size) {
        *slot = build(data, size);
    }
    let Some(built) = slot.as_ref() else { return };
    drawing.widest_step.set(drawing.widest_step.get().max(built.step));
    let mut shift = drawing.slide.clamp(0.0, 1.0) * built.step;
    if drawing.snap {
        shift = shift.round();
    }
    let (dx, dy) = (f32::from(bounds.origin.x) + shift, f32::from(bounds.origin.y));
    let pt = |(x, y): (f32, f32)| point(px(x + dx), px(y + dy));
    for (k, (points, segments)) in built.edges.iter().enumerate() {
        let (Some(&first), Some(&last)) = (points.first(), points.last()) else { continue };
        // the band: along its upper edge, down to the edge below it (or the bottom), back along that edge
        let mut b = PathBuilder::fill();
        b.move_to(pt(first));
        for s in segments {
            b.cubic_bezier_to(pt(s[3]), pt(s[1]), pt(s[2]));
        }
        match k.checked_sub(1).map(|j| &built.edges[j]) {
            Some((below, below_segments)) => {
                b.line_to(pt(*below.last().unwrap_or(&last)));
                for s in below_segments.iter().rev() {
                    b.cubic_bezier_to(pt(s[0]), pt(s[2]), pt(s[1]));
                }
            }
            None => {
                b.line_to(pt((last.0, built.bottom)));
                b.line_to(pt((first.0, built.bottom)));
            }
        }
        b.close();
        let color = colors.get(k).copied().unwrap_or(outline);
        if let Ok(path) = b.build() {
            window.paint_path(path, Hsla { a: color.a * 0.55, ..color });
        }
        // a hairline on each band's upper edge keeps two bands of a similar colour apart
        let mut line = PathBuilder::stroke(px(1.0));
        line.move_to(pt(first));
        for s in segments {
            line.cubic_bezier_to(pt(s[3]), pt(s[1]), pt(s[2]));
        }
        if let Ok(path) = line.build() {
            window.paint_path(path, color);
        }
    }
    // the total's outline over everything
    if let Some((points, segments)) = built.edges.last()
        && let Some(&first) = points.first()
    {
        let mut line = PathBuilder::stroke(px(1.75));
        line.move_to(pt(first));
        for s in segments {
            line.cubic_bezier_to(pt(s[3]), pt(s[1]), pt(s[2]));
        }
        if let Ok(path) = line.build() {
            window.paint_path(path, outline);
        }
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::{Stacked, build, decimated};
    use std::sync::Arc;

    #[test]
    fn the_outline_is_the_sum_of_the_bands() {
        let s = Stacked { bands: vec![vec![1.0, 2.0], vec![10.0, f32::NAN], vec![-3.0, 5.0]], max: 20.0, span: 60, bucket: 1 };
        assert_eq!(s.totals(), vec![11.0, 7.0]);
    }

    #[test]
    fn thinning_averages_and_keeps_the_sum() {
        let bands = vec![(0..100).map(|i| i as f32).collect::<Vec<_>>(), vec![1.0; 100]];
        let (d, bucket) = decimated(&bands, 10);
        assert_eq!(bucket, 10);
        assert_eq!(d[0].len(), 10);
        // the newest bucket is the mean of 90..99
        assert!((d[0][9] - 94.5).abs() < 1e-4);
        assert!(d[1].iter().all(|v| (*v - 1.0).abs() < 1e-6));
        // short enough already: unchanged
        let (same, b) = decimated(&bands, 1000);
        assert_eq!((same, b), (bands.clone(), 1));
    }

    #[test]
    fn bands_are_laid_out_upward_and_stay_inside() {
        let s = Arc::new(Stacked { bands: vec![vec![10.0; 5], vec![20.0; 5], vec![500.0; 5]], max: 50.0, span: 5, bucket: 1 });
        let b = build(&s, (100.0, 52.0)).unwrap();
        assert_eq!(b.edges.len(), 3);
        // the first edge sits at a fifth of the height, the second higher, the third clipped to the top
        let y = |k: usize| b.edges[k].0[0].1;
        assert!(y(0) > y(1) && y(1) > y(2));
        assert!((y(2) - 1.0).abs() < 1e-4, "clamped to the top inset: {}", y(2));
        assert!((b.edges[0].0[4].0 - 100.0).abs() < 1e-4, "the newest point at the right edge");
        assert!(build(&Arc::new(Stacked { bands: vec![vec![1.0]], max: 1.0, span: 5, bucket: 1 }), (100.0, 50.0)).is_none());
    }
}
