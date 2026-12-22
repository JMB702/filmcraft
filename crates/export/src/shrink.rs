//! Area-averaged reduction of a finished frame, for the smaller copies an export writes beside the
//! main file ([`crate::SizeCopy`]).

/// A component of a finished frame: 8-bit code values, or the encoded floats of an HDR export.
pub(crate) trait Component: Copy + Default + Send + Sync {
    fn to_f32(self) -> f32;
    fn from_f32(v: f32) -> Self;
}

impl Component for u8 {
    fn to_f32(self) -> f32 {
        f32::from(self)
    }
    fn from_f32(v: f32) -> Self {
        (v + 0.5) as u8 // saturates
    }
}

impl Component for f32 {
    fn to_f32(self) -> f32 {
        self
    }
    fn from_f32(v: f32) -> Self {
        v
    }
}

/// For each of `to` output positions along an axis of `from`: the first source position it covers
/// and the share each covered one has in it (the shares add up to 1).
fn spans(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let step = from as f64 / to.max(1) as f64;
    (0..to)
        .map(|i| {
            let (a, b) = (i as f64 * step, (i + 1) as f64 * step);
            let first = (a.floor() as usize).min(from.saturating_sub(1));
            let end = (b.ceil() as usize).clamp(first + 1, from.max(first + 1));
            let mut w: Vec<f32> = (first..end).map(|s| (b.min((s + 1) as f64) - a.max(s as f64)).max(0.0) as f32).collect();
            // a sliver left by rounding (a position ending at 2.0000000001) is no pixel of its own
            while w.len() > 1 && w.last().is_some_and(|x| *x < 1e-4) {
                w.pop();
            }
            let sum: f32 = w.iter().sum();
            w.iter_mut().for_each(|x| *x = if sum > 0.0 { *x / sum } else { 1.0 });
            (first, w)
        })
        .collect()
}

/// Which source pixels make each pixel of the smaller frame. Made once per export.
pub(crate) struct Shrink {
    from: (usize, usize),
    cols: Vec<(usize, Vec<f32>)>,
    rows: Vec<(usize, Vec<f32>)>,
}

impl Shrink {
    pub(crate) fn new(from: (u32, u32), to: (u32, u32)) -> Self {
        let n = |v: u32| v as usize;
        Shrink { from: (n(from.0), n(from.1)), cols: spans(n(from.0), n(to.0)), rows: spans(n(from.1), n(to.1)) }
    }

    /// The smaller frame of `src`, which holds `C` components per pixel. Empty when `src` is not a
    /// frame of the size this was made for (as for the unused half of a [`crate::job`] frame).
    pub(crate) fn run<T: Component, const C: usize>(&self, src: &[T]) -> Vec<T> {
        let stride = self.from.0 * C;
        if stride == 0 || src.len() != stride * self.from.1 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.cols.len() * self.rows.len() * C);
        let mut line = vec![0f32; stride];
        for (first, weights) in &self.rows {
            line.fill(0.0);
            for (row, w) in src.chunks_exact(stride).skip(*first).zip(weights) {
                for (sum, v) in line.iter_mut().zip(row) {
                    *sum += v.to_f32() * w;
                }
            }
            let pixels = line.as_chunks::<C>().0;
            for (first, weights) in &self.cols {
                let mut px = [0f32; C];
                for (p, w) in pixels.iter().skip(*first).zip(weights) {
                    for (sum, v) in px.iter_mut().zip(p) {
                        *sum += v * w;
                    }
                }
                out.extend(px.map(T::from_f32));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_smaller_frame_is_the_average_of_what_it_covers() {
        // 4x2 to 2x1: each pixel is the mean of a 2x2 block
        let grey = |v: u8| [v, v, v, 255];
        let src: Vec<u8> = [0, 100, 10, 20, 100, 200, 30, 40].into_iter().flat_map(grey).collect();
        assert_eq!(Shrink::new((4, 2), (2, 1)).run::<u8, 4>(&src), [grey(100), grey(25)].concat());
    }

    #[test]
    fn uneven_ratios_keep_flat_colour_and_full_range() {
        for (from, to) in [((1920, 1080), (640, 360)), ((608, 1080), (202, 360)), ((7, 5), (3, 2)), ((5, 5), (5, 5)), ((3, 1), (1, 1))] {
            let n = (from.0 * from.1) as usize;
            let s = Shrink::new(from, to);
            for v in [0u8, 1, 127, 254, 255] {
                let small = s.run::<u8, 4>(&vec![v; n * 4]);
                assert_eq!(small.len(), (to.0 * to.1 * 4) as usize);
                assert!(small.iter().all(|x| *x == v), "{from:?} to {to:?}: flat {v} stays flat");
            }
            let hdr = s.run::<f32, 3>(&vec![0.25; n * 3]);
            assert!(hdr.len() == (to.0 * to.1 * 3) as usize && hdr.iter().all(|x| (x - 0.25).abs() < 1e-5));
        }
    }

    #[test]
    fn a_frame_of_another_size_gives_nothing() {
        let s = Shrink::new((4, 4), (2, 2));
        assert!(s.run::<u8, 4>(&[]).is_empty());
        assert!(s.run::<u8, 4>(&[0; 63]).is_empty());
        assert!(Shrink::new((0, 0), (0, 0)).run::<u8, 4>(&[]).is_empty());
    }
}
