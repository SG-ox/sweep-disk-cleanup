//! Squarified treemap layout (Bruls, Huizing & van Wijk) in a 0..100 space,
//! so the frontend can drop the rectangles straight into percentage CSS.

use serde::Serialize;

#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Cell {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub items: u64,
    pub share: f64,
    pub is_dir: bool,
    pub drillable: bool,
    /// True for the "N smaller folders" roll-up tile.
    pub bucket: bool,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// oklch hue: 28 (largest, red) through ~170 (smallest, green),
    /// matching the heat ramp in the source design.
    pub hue: f64,
}

pub struct Item {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub items: u64,
    pub is_dir: bool,
    pub drillable: bool,
    pub bucket: bool,
}

fn worst(min: f64, max: f64, sum: f64, side: f64) -> f64 {
    if min <= 0.0 || sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let s2 = sum * sum;
    let w2 = side * side;
    ((w2 * max) / s2).max(s2 / (w2 * min))
}

/// `items` must already be sorted largest first.
pub fn layout(items: &[Item], width: f64, height: f64) -> Vec<Cell> {
    let items: Vec<&Item> = items.iter().filter(|i| i.size > 0).collect();
    if items.is_empty() {
        return Vec::new();
    }

    let total: f64 = items.iter().map(|i| i.size as f64).sum();
    let scale = width * height / total;
    let areas: Vec<f64> = items.iter().map(|i| i.size as f64 * scale).collect();

    let mut rect = Rect { x: 0.0, y: 0.0, w: width, h: height };
    let mut rects: Vec<Rect> = Vec::with_capacity(items.len());

    let mut i = 0usize;
    while i < areas.len() {
        let side = rect.w.min(rect.h);
        if side <= 0.0 {
            // Ran out of room — park the remainder as zero-size cells.
            for _ in i..areas.len() {
                rects.push(Rect { x: rect.x, y: rect.y, w: 0.0, h: 0.0 });
            }
            break;
        }

        // Grow the current row for as long as the aspect ratio keeps improving.
        let mut j = i + 1;
        let mut rmin = areas[i];
        let mut rmax = areas[i];
        let mut rsum = areas[i];
        while j < areas.len() {
            let a = areas[j];
            let nmin = rmin.min(a);
            let nmax = rmax.max(a);
            let nsum = rsum + a;
            if worst(nmin, nmax, nsum, side) <= worst(rmin, rmax, rsum, side) {
                rmin = nmin;
                rmax = nmax;
                rsum = nsum;
                j += 1;
            } else {
                break;
            }
        }

        if rect.w >= rect.h {
            let strip = rsum / rect.h;
            let mut y = rect.y;
            for k in i..j {
                let h = areas[k] / rsum * rect.h;
                rects.push(Rect { x: rect.x, y, w: strip, h });
                y += h;
            }
            rect.x += strip;
            rect.w -= strip;
        } else {
            let strip = rsum / rect.w;
            let mut x = rect.x;
            for k in i..j {
                let w = areas[k] / rsum * rect.w;
                rects.push(Rect { x, y: rect.y, w, h: strip });
                x += w;
            }
            rect.y += strip;
            rect.h -= strip;
        }

        i = j;
    }

    let n = items.len().max(2) as f64;
    items
        .iter()
        .zip(rects.iter())
        .enumerate()
        .map(|(idx, (it, r))| Cell {
            name: it.name.clone(),
            path: it.path.clone(),
            size: it.size,
            items: it.items,
            share: it.size as f64 / total * 100.0,
            is_dir: it.is_dir,
            drillable: it.drillable,
            bucket: it.bucket,
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
            hue: 28.0 + (idx as f64 / (n - 1.0)).min(1.0) * 142.0,
        })
        .collect()
}
