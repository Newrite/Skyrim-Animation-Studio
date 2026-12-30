// SDS Anim Studio viewport: lit textured meshes and coloured lines.

struct Camera {
    view_proj: mat4x4<f32>,
    light: vec4<f32>, // direction to key, extra ambient
    eye: vec4<f32>, // camera position, material channel
    power: vec4<f32>, // key and fill
    lamp: vec4<f32>,
    lamp_color: vec4<f32>,
    room_rgb: array<vec4<f32>,3>,
    room_dir: vec4<f32>,
    room_color: vec4<f32>,
    room_lights: array<vec4<f32>,24>,

};
@group(0) @binding(0) var<uniform> camera: Camera;

struct Material {
    tint: vec4<f32>,
    // x = alpha-test threshold (0 = off), y = 1 when the texture is the
    // white fallback, z = alpha blend, w = clay preview.
    params: vec4<f32>,
    spec: vec4<f32>,
    maps: vec4<f32>, // gloss, env scale, slot 5 probe, PBR + normal bits
    uv: vec4<f32>,
    emission: vec4<f32>,
    hair: vec4<f32>,
};
@group(1) @binding(0) var diffuse: texture_2d<f32>;
@group(1) @binding(1) var diffuse_sampler: sampler;
@group(1) @binding(2) var<uniform> material: Material;

@group(1) @binding(3) var normal_map: texture_2d<f32>;
@group(1) @binding(4) var packed_map: texture_2d<f32>;
@group(1) @binding(5) var glow_map: texture_2d<f32>;
@group(1) @binding(6) var spec_map: texture_2d<f32>;

struct MeshIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) row0: vec3<f32>,
    @location(5) row1: vec3<f32>,
    @location(6) row2: vec3<f32>,
};

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) world: vec3<f32>,
    @location(3) color: vec4<f32>,
    @location(4) row0: vec3<f32>,
    @location(5) row1: vec3<f32>,
    @location(6) row2: vec3<f32>,
};

@vertex
fn vs_mesh(v: MeshIn) -> MeshOut {
    var o: MeshOut;
    o.clip = camera.view_proj * vec4<f32>(v.pos, 1.0);
    o.normal = v.normal;
    o.world = v.pos;
    o.color = v.color;
    o.row0 = v.row0;
    o.row1 = v.row1;
    o.row2 = v.row2;
    o.uv = v.uv * material.uv.zw + material.uv.xy;
    return o;
}

@fragment
fn fs_mesh(f: MeshOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let tex = textureSample(diffuse, diffuse_sampler, f.uv);
    let nm = textureSample(normal_map, diffuse_sampler, f.uv);
    let packed = textureSample(packed_map, diffuse_sampler, f.uv);
    let glow = textureSample(glow_map, diffuse_sampler, f.uv);
    let geo = normalize(select(-f.normal, f.normal, front));
    let tb = cotangent_axes(geo, f.world, f.uv);
    let bits = u32(material.maps.w);
    let clay = material.params.w > 0.5;
    let mapped = (bits & 2u) != 0u && !clay;
    var n = geo;
    let msn = (bits & 4u) != 0u;
    if mapped && msn {
        let local = nm.rbg * 2.0 - 1.0;
        let world = vec3<f32>(dot(f.row0,local),dot(f.row1,local),dot(f.row2,local));
        if dot(world,world) > 1e-8 { n = normalize(world); }
    } else if mapped {
        n = perturb_normal(geo, tb, cs_normal(nm.rgb));
    }
    let coverage = tex.a * material.tint.a * f.color.a;
    if material.params.x > 0.0 && coverage < material.params.x { discard; }

    let channel = u32(camera.eye.w);
    if channel == 8u {
        let a = select(1.0, saturate(coverage), material.params.z > 0.5);
        return vec4<f32>(f.color.rgb * a, a);
    }
    var l = normalize(camera.light.xyz);
    let v = normalize(camera.eye.xyz - f.world);
    var paint = tex.rgb * f.color.rgb;
    if material.hair.w > 0.5 && channel != 7u {
        paint = cs_hair(tex.rgb, f.color.rgb, material.hair.rgb);
    }
    let base = select(paint, vec3<f32>(1.0), clay) * material.tint.rgb;
    var tail = packed;
    if material.maps.z == 3.0 { tail = textureSampleLevel(packed_map, diffuse_sampler, f.uv, 15.0); }
    let spec_factor = select(select(0.0, nm.a, mapped && !msn), textureSample(spec_map, diffuse_sampler, f.uv).r, (bits & 8u) != 0u);
    var s = cs_surface((bits & 1u) != 0u, u32(material.maps.z), tail, packed, base,
                       material.spec, material.maps.x, material.maps.y, spec_factor);
    if material.hair.w > 0.5 && channel == 0u {
        s.strand = cs_strand(f.color.rgb, n, tb[1]);
    }
    let ambient = max(vec3<f32>(0.0),cs_ambient(n,camera.room_rgb[0],camera.room_rgb[1],camera.room_rgb[2])) * camera.power.y + camera.light.w;
    if camera.power.z>0.5 && length(camera.room_dir.xyz)>0.001 { l=normalize(camera.room_dir.xyz); }
    let key=camera.room_color.rgb*camera.power.x;
    var local=CsLocal();
    if channel==0u && !clay {
        for(var i=0u;i<u32(camera.room_color.w);i++){
            local=cs_add(local,cs_point(s,f.world,n,v,camera.room_lights[i*2u],camera.room_lights[i*2u+1u].xyz*camera.power.x));
        }
        if camera.lamp_color.w>0.0 {
            local=cs_add(local,cs_point(s,f.world,n,v,camera.lamp,camera.lamp_color.rgb*camera.lamp_color.w));
        }
    }
    let emission = material.emission.rgb * cs_linear(glow.rgb);
    var lit = base * (ambient + key*saturate(dot(n,l)) + local.diffuse);
    if !clay {
        if channel > 0u && channel < 7u {
            lit = cs_debug(channel,s,base,n);
        } else if s.kind != 0u && channel != 7u {
            lit = cs_lit(s,n,v,l,key,ambient,local,emission);
        } else if (bits & 1u) == 0u {
            lit += emission + key*cs_direct(s,n,v,l) + local.specular;
        }
    }
    let a = select(1.0, saturate(coverage), material.params.z > 0.5);
    // Additive and premultiplied layers share One, OneMinusSrcAlpha.
    // Debug passes show the material under a transparent highlight shell.
    if material.params.z>1.5 {
        return vec4<f32>(tonemap_lit(lit) * select(0.0,a,channel==0u),0.0);
    }
    return vec4<f32>(tonemap_lit(lit) * a, a);
}

struct FxIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) additive: f32,
    @location(4) mode: f32,
    @location(5) grey: vec3<f32>,
};

struct FxOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) additive: f32,
    @location(3) mode: f32,
    @location(4) grey: vec3<f32>,
};

@group(1) @binding(0) var fx_tex: texture_2d<f32>;
@group(1) @binding(1) var fx_sampler: sampler;
@group(1) @binding(2) var fx_ramp: texture_2d<f32>;
@group(1) @binding(3) var fx_ramp_sampler: sampler;

@vertex
fn vs_fx(v: FxIn) -> FxOut {
    var o: FxOut;
    o.clip = camera.view_proj * vec4<f32>(v.pos, 1.0);
    o.uv = v.uv;
    o.color = v.color;
    o.additive = v.additive;
    o.mode = v.mode;
    o.grey = v.grey;
    return o;
}

// Greyscale-to-palette (BSEffectShader SLSF1 bits 4/5), as Effect.hlsl and
// Aether's shader do it: colour = ramp(base.g, colour.r × BaseColor.r) ×
// BaseColorScale; alpha = ramp(base.a, alpha × BaseColor.a).
// grey = (base colour scale, colour row factor, alpha factor).
// Output is premultiplied: additive effects write alpha 0 (src + dst).
@fragment
fn fs_fx(f: FxOut) -> @location(0) vec4<f32> {
    let tex = textureSample(fx_tex, fx_sampler, f.uv);
    var c = tex * f.color;
    let mode = u32(f.mode + 0.5);
    if ((mode & 1u) != 0u) {
        let ramp = textureSampleLevel(fx_ramp, fx_ramp_sampler, vec2<f32>(clamp(tex.g, 0.0, 1.0), clamp(f.color.r * f.grey.y, 0.0, 1.0)), 0.0);
        c = vec4<f32>(ramp.rgb * f.grey.x, c.a);
    }
    if ((mode & 2u) != 0u) {
        let ramp = textureSampleLevel(fx_ramp, fx_ramp_sampler, vec2<f32>(clamp(tex.a, 0.0, 1.0), clamp(f.color.a * f.grey.z, 0.0, 1.0)), 0.0);
        c.a = ramp.a;
    }
    let a = clamp(c.a, 0.0, 1.0);
    return vec4<f32>(c.rgb * a, a * (1.0 - f.additive));
}

struct LineIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_line(v: LineIn) -> LineOut {
    var o: LineOut;
    o.clip = camera.view_proj * vec4<f32>(v.pos, 1.0);
    o.color = v.color;
    return o;
}

@fragment
fn fs_line(f: LineOut) -> @location(0) vec4<f32> {
    return vec4<f32>(f.color.rgb * f.color.a, f.color.a);
}
