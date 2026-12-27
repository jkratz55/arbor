//! Original Arbor branch mark. Render at the largest icon size before producing the iconset.
pub fn icon() -> Vec<u8> {
    let mut out = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 0, 4, 32, 40];
    for y in 0..1024 {
        for x in 0..1024 {
            let (x, y) = (x as f64 - 511.5, y as f64 - 511.5);
            let edge = (x.powi(5).abs() + y.powi(5).abs()).powf(0.2) - 413.;
            let glow = (-(x + 240.).hypot(y + 350.) / 490.).exp();
            let mut rgb = [6. + 18. * glow, 65. + 106. * glow, 69. + 78. * glow];
            let mut blend = |c: [f64; 3], dist: f64| {
                for (v, n) in rgb.iter_mut().zip(c) {
                    *v += (n - *v) * (0.5 - dist).clamp(0., 1.)
                }
            };
            let white = [244., 255., 247.];
            let mint = [137., 241., 185.];
            let distance = |ax: f64, ay: f64, bx: f64, by: f64| {
                let (dx, dy) = (bx - ax, by - ay);
                let u = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
                (x - ax - dx * u).hypot(y - ay - dy * u)
            };
            blend([64., 186., 156.], (edge + 3.).abs() - 1.5);
            blend(mint, distance(-93., 76., 155., -90.) - 30.);
            blend(mint, distance(155., -90., 155., -160.) - 30.);
            blend(white, distance(-93., -194., -93., 202.) - 31.);
            for (a, b, color) in [
                (-93., -194., white),
                (-93., 202., white),
                (155., -160., mint),
            ] {
                let d = (x - a).hypot(y - b);
                blend(color, d - 87.);
                blend([6., 89., 86.], d - 36.);
            }
            let shadow = (1. - (edge - 7.).max(0.) / 38.).max(0.).powi(2) * 0.2;
            let alpha = (0.5 - edge).clamp(0., 1.);
            for component in rgb.iter().rev() {
                out.push((component * alpha) as u8)
            }
            out.push(((alpha + (1. - alpha) * shadow) * 255.) as u8);
        }
    }
    out
}
