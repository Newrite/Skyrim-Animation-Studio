//! Per-vertex signed change of the most deformed adjacent edge.
//! Display only. The metric compares the current pose with the weighted
//! outfit's undeformed skin-space positions and cancels uniform actor scale.
use crate::{character::SkinMesh, render::MeshVertex};

fn length(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn ratio(rest: f32, posed: f32, scale: f32) -> f32 {
    let baseline = rest * scale.abs();
    if baseline < 1e-4 {
        return 0.;
    }
    posed / baseline - 1.
}

pub fn paint(mesh: &SkinMesh, vertices: &mut [MeshVertex], scale: f32) {
    let mut strain = vec![0.0f32; vertices.len()];
    if mesh.raw.len() == vertices.len() {
        for tri in mesh.indices.chunks_exact(3) {
            for k in 0..3 {
                let i = tri[k] as usize;
                let j = tri[(k + 1) % 3] as usize;
                if i >= vertices.len() || j >= vertices.len() {
                    continue;
                }
                let s = ratio(
                    length(mesh.raw[i].0, mesh.raw[j].0),
                    length(vertices[i].pos, vertices[j].pos),
                    scale,
                );
                for q in [i, j] {
                    if s.abs() > strain[q].abs() {
                        strain[q] = s;
                    }
                }
            }
        }
    }
    for (v, s) in vertices.iter_mut().zip(strain) {
        let end = if s > 0. {
            [1., 0.15, 0.04]
        } else {
            [0.02, 0.4, 1.]
        };
        let t = (s.abs() * 4.).min(1.);
        let gray = 0.24 + 0.18 * v.normal[2].max(0.);
        for (c, e) in v.color[..3].iter_mut().zip(end) {
            *c = gray + t * (e - gray);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scale_is_not_strain() {
        let a = length([1., 0., 0.], [1., 2., 0.]);
        let b = length([5., 3., 5.], [0., 3., 5.]);
        assert_eq!(ratio(a, b, 2.5), 0.);
        assert_eq!(ratio(0., 2., 1.), 0.);
        assert_eq!(ratio(1., 1.25, 1.), 0.25);
        assert_eq!(ratio(1., 0.75, 1.), -0.25);
    }
}
