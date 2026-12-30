# SMP preview

The preview loads XML paths from the NIF's `HDT Skinned Mesh Physics Object`
extra data through the active virtual filesystem. The solver in
[`smp.rs`](../crates/app/src/smp.rs) runs at 60 Hz with four substeps and
eight constraint passes per substep. It interpolates keyframed bones and
simulates positive-mass bones. Seeking backward rebuilds the simulation at
the start of the clip.

## Collision shapes

The XML reader follows the BodySlide port of FSMP in
`src/physics/SystemBuilder.cpp` and `src/physics/hdt/` in the
`bodyslide-and-outfit-studio` repository. The relevant references are
`hdtSkinnedMeshBody.cpp` for skinning and tag filters and
`hdtSkinnedMeshAlgorithm.cpp` for contact geometry.

* Shape names match case-insensitively. A missing `_BDO_`-prefixed shape
  can bind to a unique unprefixed shape when the XML has no separate
  declaration for it. The preview logs this substitution.
* Both shapes must permit the pair. Each shape uses its allow list when
  present and its exclusion list otherwise.
* Vertex spheres use the skin-weighted bone margin multipliers and scales.
  The obstacle can be another sphere or a triangle. Triangle penetration
  controls the back-face depth. A negative value reverses the normal and
  zero gives a two-sided surface. Both spellings `penetration` and
  `prenetration` are accepted.
* Contact corrections use inverse mass, rotational inertia, skin weights
  and triangle barycentric coordinates. A bone's contribution must exceed
  its XML weight threshold. Contributions from a shared bone are combined
  before calculating the correction.

## Preview limits

The position-based solver approximates Bullet's constraints and contact
response. It samples up to 250 moving vertices per shape, builds obstacle
geometry once per step and checks contacts every other substep. Thin or
fast-moving geometry can pass through an obstacle. The preview uses the
deepest contact per sampled vertex and limits large translations when a
vertex is almost entirely pinned.

Set `SDS_SMP_DEBUG=1` to print shape counts, contact counts, constraint
errors and timing. Run the focused tests from the Studio repository with
`cargo test --locked -p sds-anim-studio smp`.
