use hephaestus_ass::contours::simplify_path;
use image::GrayImage;
use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write,
    sync::LazyLock,
};

type Vertex = (u32, u32);
type Ring = Vec<Vertex>;

fn append(path: &mut String, ring: &[Vertex]) {
    if !path.is_empty() {
        path.push(' ');
    }
    let (x, y) = ring[0];
    write!(path, "m {x} {y} l").unwrap();
    for &(x, y) in &ring[1..] {
        write!(path, " {x} {y}").unwrap();
    }
}

pub fn contour(mask: &GrayImage) -> Result<String, String> {
    contour_with_error(mask, 0.)
}

pub fn contour_with_error(mask: &GrayImage, error: f64) -> Result<String, String> {
    if !(0.0..=5.0).contains(&error) {
        return Err("Contour tolerance must be between 0 and 5 pixels.".into());
    }
    let (w, h) = mask.dimensions();
    let mut edges: BTreeMap<(u32, u32), Vec<(u32, u32)>> = BTreeMap::new();
    for (x, y, p) in mask.enumerate_pixels() {
        if p[0] == 0 {
            continue;
        }
        if y == 0 || mask.get_pixel(x, y - 1)[0] == 0 {
            edges.entry((x, y)).or_default().push((x + 1, y));
        }
        if x + 1 == w || mask.get_pixel(x + 1, y)[0] == 0 {
            edges.entry((x + 1, y)).or_default().push((x + 1, y + 1));
        }
        if y + 1 == h || mask.get_pixel(x, y + 1)[0] == 0 {
            edges.entry((x + 1, y + 1)).or_default().push((x, y + 1));
        }
        if x == 0 || mask.get_pixel(x - 1, y)[0] == 0 {
            edges.entry((x, y + 1)).or_default().push((x, y));
        }
        if edges.len() > 500_000 {
            return Err("The mask contour exceeds 500,000 vertices.".into());
        }
    }

    let simplify = error > 0. && edges.values().all(|out| out.len() == 1);
    let mut path = String::new();
    let mut rings = Vec::new();
    while let Some((&start, _)) = edges.first_key_value() {
        let mut p = start;
        let mut vertices = vec![start];
        let mut last = None;
        loop {
            let next = edges
                .get_mut(&p)
                .and_then(Vec::pop)
                .ok_or("Invalid mask boundary")?;
            if edges[&p].is_empty() {
                edges.remove(&p);
            }
            let direction = (next.0 as i64 - p.0 as i64, next.1 as i64 - p.1 as i64);
            if last != Some(direction) && p != start {
                vertices.push(p);
            }
            p = next;
            last = Some(direction);
            if p == start {
                break;
            }
        }
        if simplify {
            rings.push(vertices);
        } else {
            append(&mut path, &vertices);
        }
    }
    if !rings.is_empty() {
        let mut budget = 32_000_000usize;
        let simpler: Vec<_> = rings
            .iter()
            .map(|ring| {
                let worst = ring.len().saturating_mul(ring.len());
                if worst > budget {
                    ring.clone()
                } else {
                    budget -= worst;
                    reduce(ring, error)
                }
            })
            .collect();
        let reduced = rings.iter().zip(&simpler).any(|(a, b)| a.len() > b.len());
        let result = if reduced
            && disjoint(&simpler)
            && preserves_pixels(mask, &rings, &simpler).unwrap_or(false)
        {
            &simpler
        } else {
            &rings
        };
        for ring in result {
            append(&mut path, ring);
        }
    }
    if path.is_empty() {
        return Err("The selected region is empty.".into());
    }
    Ok(path)
}

fn sides(ring: &[Vertex]) -> impl Iterator<Item = (Vertex, Vertex)> + '_ {
    ring.iter()
        .copied()
        .zip(ring.iter().copied().cycle().skip(1))
}

fn area(ring: &[Vertex]) -> i64 {
    sides(ring)
        .map(|(a, b)| i64::from(a.0) * i64::from(b.1) - i64::from(a.1) * i64::from(b.0))
        .sum()
}

fn reduce(ring: &Ring, error: f64) -> Ring {
    if ring.len() <= 4 {
        return ring.clone();
    }
    let points: Vec<_> = ring
        .iter()
        .map(|&(x, y)| [f64::from(x), f64::from(y)])
        .collect();
    let simpler: Ring = simplify_path(&points, error)
        .into_iter()
        .map(|[x, y]| (x as u32, y as u32))
        .collect();
    if simpler.len() >= 3
        && simpler.len() < ring.len()
        && area(ring).signum() == area(&simpler).signum()
    {
        simpler
    } else {
        ring.clone()
    }
}

fn cross(a: Vertex, b: Vertex, c: Vertex) -> i64 {
    (i64::from(b.0) - i64::from(a.0)) * (i64::from(c.1) - i64::from(a.1))
        - (i64::from(b.1) - i64::from(a.1)) * (i64::from(c.0) - i64::from(a.0))
}

fn disjoint(rings: &[Ring]) -> bool {
    let mut edges: Vec<_> = rings
        .iter()
        .enumerate()
        .flat_map(|(r, ring)| {
            sides(ring)
                .enumerate()
                .map(move |(i, (a, b))| (a.0.min(b.0), a.0.max(b.0), r, i, a, b))
        })
        .collect();
    edges.sort_unstable_by_key(|e| e.0);
    let mut remaining = (edges.len() * 80).clamp(20_000, 2_000_000);
    for (n, &(_, right, r, i, a, b)) in edges.iter().enumerate() {
        for &(left, _, s, j, c, d) in &edges[n + 1..] {
            if left > right {
                break;
            }
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            if a.1.max(b.1) < c.1.min(d.1) || c.1.max(d.1) < a.1.min(b.1) {
                continue;
            }
            if r == s && (i.abs_diff(j) == 1 || i.abs_diff(j) + 1 == rings[r].len()) {
                let (left, mid, right) = if b == c { (a, b, d) } else { (c, d, b) };
                if cross(left, mid, right) == 0
                    && (i64::from(left.0) - i64::from(mid.0))
                        * (i64::from(right.0) - i64::from(mid.0))
                        + (i64::from(left.1) - i64::from(mid.1))
                            * (i64::from(right.1) - i64::from(mid.1))
                        >= 0
                {
                    return false;
                }
                continue;
            }
            if cross(a, b, c).signum() * cross(a, b, d).signum() <= 0
                && cross(c, d, a).signum() * cross(c, d, b).signum() <= 0
            {
                return false;
            }
        }
    }
    true
}

const NEIGHBORS: [(i32, i32); 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

fn components(bits: u8, diagonal: bool) -> u8 {
    let mut unseen = bits;
    let mut count = 0;
    while unseen != 0 {
        let mut pending = 1u8 << unseen.trailing_zeros();
        let mut group = 0;
        while pending != 0 {
            let i = pending.trailing_zeros() as usize;
            let bit = 1u8 << i;
            pending &= !bit;
            unseen &= !bit;
            group |= bit;
            for (j, &(x, y)) in NEIGHBORS.iter().enumerate() {
                let dx = (x - NEIGHBORS[i].0).abs();
                let dy = (y - NEIGHBORS[i].1).abs();
                if dx.max(dy) <= 1 && (diagonal || dx + dy == 1) {
                    pending |= (1u8 << j) & unseen;
                }
            }
        }
        if diagonal || group & 0x55 != 0 {
            count += 1;
        }
    }
    count
}

static SIMPLE: LazyLock<[bool; 256]> = LazyLock::new(|| {
    std::array::from_fn(|n| components(n as u8, false) == 1 && components(!(n as u8), true) == 1)
});

fn half_covered(rings: &[Ring], x0: u32, y0: u32, stride: usize) -> HashSet<usize> {
    let mut ties = HashSet::new();
    for ring in rings {
        for (a, b) in sides(ring) {
            let (dx, dy) = (
                i64::from(b.0) - i64::from(a.0),
                i64::from(b.1) - i64::from(a.1),
            );
            if dx == 0 || dy == 0 {
                continue;
            }
            let (mut g, mut rest) = (dx.abs(), dy.abs());
            while rest != 0 {
                (g, rest) = (rest, g % rest);
            }
            let (sx, sy) = (dx / g, dy / g);
            if sx % 2 == 0 || sy % 2 == 0 {
                continue;
            }
            for k in 0..g {
                let x = (2 * i64::from(a.0 - x0) + (2 * k + 1) * sx - 1) / 2;
                let y = (2 * i64::from(a.1 - y0) + (2 * k + 1) * sy - 1) / 2;
                ties.insert((y as usize + 1) * stride + x as usize + 1);
            }
        }
    }
    ties
}

fn stable_coverage(pixels: &[u8], offsets: &[isize; 8], ties: &HashSet<usize>) -> bool {
    for &at in ties {
        let mut fixed = 0u8;
        let mut variable = 0u8;
        for (i, &d) in offsets.iter().enumerate() {
            let neighbor = at.wrapping_add_signed(d);
            if ties.contains(&neighbor) {
                variable |= 1 << i;
            } else {
                fixed |= pixels[neighbor] << i;
            }
        }
        let mut choice = variable;
        loop {
            if !SIMPLE[(fixed | choice) as usize] {
                return false;
            }
            if choice == 0 {
                break;
            }
            choice = (choice - 1) & variable;
        }
    }
    true
}

fn preserves_pixels(mask: &GrayImage, original: &[Ring], rings: &[Ring]) -> Result<bool, String> {
    let (mut x0, mut y0, mut x1, mut y1) = (mask.width(), mask.height(), 0, 0);
    for &(x, y) in original.iter().flatten() {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }

    let (w, h) = (x1 - x0, y1 - y0);
    let paths: Vec<_> = rings
        .iter()
        .map(|ring| {
            ring.iter()
                .map(|&(x, y)| [f64::from(x - x0), f64::from(y - y0)])
                .collect()
        })
        .collect();
    let target = crate::guide::raster(&paths, w, h)?;
    let stride = w as usize + 2;
    let mut pixels = vec![0u8; stride * (h as usize + 2)];
    let mut different = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let at = (y as usize + 1) * stride + x as usize + 1;
            pixels[at] = u8::from(mask[(x + x0, y + y0)][0] != 0);
            if (target[(x, y)][0] != 0) != (pixels[at] != 0) {
                different.push(at);
            }
        }
    }
    let offsets = NEIGHBORS.map(|(dx, dy)| dy as isize * stride as isize + dx as isize);
    for _ in 0..16 {
        if different.is_empty() {
            break;
        }
        let before = different.len();
        different.retain(|&at| {
            let mut pattern = 0;
            for (i, &offset) in offsets.iter().enumerate() {
                pattern |= pixels[at.wrapping_add_signed(offset)] << i;
            }
            if SIMPLE[pattern as usize] {
                pixels[at] ^= 1;
                false
            } else {
                true
            }
        });
        if before == different.len() {
            break;
        }
    }
    Ok(different.is_empty()
        && stable_coverage(&pixels, &offsets, &half_covered(rings, x0, y0, stride)))
}
