use std::collections::BTreeMap;

type Point = [u32; 2];

#[derive(Clone, Copy)]
struct Edge {
    start: Point,
    end: Point,
    d: i32,
}

const MAX: u32 = 250_000_000;

pub fn compact(rects: &[[u32; 4]]) -> Option<Vec<Vec<[u32; 2]>>> {
    if rects.len() < 2 {
        return None;
    }
    let rings = loops(rects)?;
    (rings.iter().map(Vec::len).sum::<usize>() < 4 * rects.len()).then_some(rings)
}

fn loops(rects: &[[u32; 4]]) -> Option<Vec<Vec<Point>>> {
    if rects
        .iter()
        .any(|&[x0, y0, x1, y1]| x0 >= x1 || y0 >= y1 || x1 > MAX || y1 > MAX)
    {
        return None;
    }
    disjoint(rects)?;
    let mut he: Vec<(u32, u32, i32)> = Vec::with_capacity(rects.len() * 4);
    let mut ve: Vec<(u32, u32, i32)> = Vec::with_capacity(rects.len() * 4);
    for &[x0, y0, x1, y1] in rects {
        he.extend([(y0, x0, 1), (y0, x1, -1), (y1, x0, -1), (y1, x1, 1)]);
        ve.extend([(x1, y0, 1), (x1, y1, -1), (x0, y0, -1), (x0, y1, 1)]);
    }
    let edges = |events, vertical: bool| -> Option<Vec<Edge>> {
        Some(
            merge(events)?
                .into_iter()
                .map(|(axis, a, b, d)| {
                    let point = |v| if vertical { [axis, v] } else { [v, axis] };
                    let (from, to) = if d > 0 { (a, b) } else { (b, a) };
                    Edge {
                        start: point(from),
                        end: point(to),
                        d,
                    }
                })
                .collect(),
        )
    };
    let h = edges(he, false)?;
    let v = edges(ve, true)?;
    let (hs, vs) = (starts(&h), starts(&v));
    let (mut uh, mut uv) = (vec![false; h.len()], vec![false; v.len()]);
    let mut out = Vec::new();
    for i0 in 0..h.len() {
        if uh[i0] {
            continue;
        }
        let (mut i, mut lp) = (i0, Vec::new());
        loop {
            uh[i] = true;
            lp.push(h[i].start);
            let j = next(&vs, &v, h[i].end, h[i].d)?;
            if uv[j] {
                return None;
            }
            uv[j] = true;
            lp.push(v[j].start);
            i = next(&hs, &h, v[j].end, -v[j].d)?;
            if i == i0 {
                break;
            }
            if uh[i] {
                return None;
            }
        }
        out.push(lp);
    }
    uv.iter().all(|&b| b).then_some(out)
}

fn disjoint(rects: &[[u32; 4]]) -> Option<()> {
    let mut ev: Vec<(u32, bool, usize)> = Vec::with_capacity(rects.len() * 2);
    for (i, r) in rects.iter().enumerate() {
        ev.push((r[0], true, i));
        ev.push((r[2], false, i));
    }
    ev.sort_unstable();
    let mut act: BTreeMap<u32, u32> = BTreeMap::new();
    for (_, ins, i) in ev {
        let [_, y0, _, y1] = rects[i];
        if !ins {
            act.remove(&y0);
            continue;
        }
        if act.range(..y1).next_back().is_some_and(|(_, &e)| e > y0) {
            return None;
        }
        act.insert(y0, y1);
    }
    Some(())
}

fn merge(mut ev: Vec<(u32, u32, i32)>) -> Option<Vec<(u32, u32, u32, i32)>> {
    ev.sort_unstable();
    let mut out = Vec::with_capacity(ev.len() / 2);
    let (mut k, mut cur, mut from) = (0, 0i32, 0u32);
    while k < ev.len() {
        let (line, pos) = (ev[k].0, ev[k].1);
        let mut nv = cur;
        while k < ev.len() && ev[k].0 == line && ev[k].1 == pos {
            nv += ev[k].2;
            k += 1;
        }
        if nv.abs() > 1 {
            return None;
        }
        if nv != cur {
            if cur != 0 {
                out.push((line, from, pos, cur));
            }
            from = pos;
            cur = nv;
        }
    }
    (cur == 0).then_some(out)
}

fn starts(es: &[Edge]) -> Vec<(Point, usize)> {
    let mut s: Vec<(Point, usize)> = es.iter().enumerate().map(|(i, e)| (e.start, i)).collect();
    s.sort_unstable();
    s
}

fn next(st: &[(Point, usize)], es: &[Edge], p: Point, d: i32) -> Option<usize> {
    let k = st.partition_point(|&(q, _)| q < p);
    let mut it = st[k..].iter().take_while(|t| t.0 == p).map(|t| t.1);
    let a = it.next()?;
    match it.next() {
        None => Some(a),
        Some(b) => Some(if es[a].d == d { a } else { b }),
    }
}
