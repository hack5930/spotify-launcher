// Draws the scene (moving blurred cover, and the sharp cover on top), and glass that bends it.

struct Uniforms {
    screen: vec2f,
    time: f32,
    kind: f32,          // 0 = scene, 1 = glass, 2 = only the rim of the window
    rect: vec4f,        // x, y, width, height
    cover: vec4f,       // the same, width 0 = no cover
    tint: vec4f,        // colour and strength
    radius: f32,
    frost: f32,
    shade: f32,
    glow: f32,
    cover_radius: f32,
    pixels: f32,        // pixels per point
    shadow: f32,
    has_image: f32,
}

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(1) @binding(0) var cover_map: texture_2d<f32>;
@group(1) @binding(1) var blur_map: texture_2d<f32>;
@group(1) @binding(2) var smooth_sampler: sampler;

struct Vertex {
    @builtin(position) clip: vec4f,
    @location(0) at: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Vertex {
    let corner = vec2f(f32(i & 1u), f32(i >> 1u));
    let margin = u.shadow * 30.0 + 1.0;
    let at = u.rect.xy - margin + corner * (u.rect.zw + 2.0 * margin);
    var out: Vertex;
    out.at = at;
    out.clip = vec4f(at.x / u.screen.x * 2.0 - 1.0, 1.0 - at.y / u.screen.y * 2.0, 0.0, 1.0);
    return out;
}

/// Distance to the edge of a rounded box. Negative inside.
fn box(p: vec2f, rect: vec4f, radius: f32) -> f32 {
    let half = rect.zw * 0.5;
    let r = min(radius, min(half.x, half.y));
    let q = abs(p - rect.xy - half) - half + r;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn backdrop(p: vec2f) -> vec3f {
    let uv = p / u.screen;
    let t = u.time;
    var c: vec3f;
    if u.has_image > 0.5 {
        var q = uv - 0.5;
        // Slow swirl, stronger near the middle.
        let turn = 0.5 * sin(t * 0.07) + 0.9 * (0.7 - length(q)) * sin(t * 0.05 + 1.0);
        q = vec2f(q.x * cos(turn) - q.y * sin(turn), q.x * sin(turn) + q.y * cos(turn));
        q += 0.07 * vec2f(sin(t * 0.11 + uv.y * 4.0), cos(t * 0.09 + uv.x * 4.0));
        c = textureSampleLevel(blur_map, smooth_sampler, 0.5 + q * 0.62, 0.0).rgb;
        let grey = dot(c, vec3f(0.2126, 0.7152, 0.0722));
        c = max(mix(vec3f(grey), c, 1.35), vec3f(0.0));
    } else {
        let a = 0.5 + 0.5 * sin(uv.x * 3.0 + t * 0.13 + 1.2 * sin(uv.y * 2.5 + 0.6));
        let b = 0.5 + 0.5 * cos(uv.y * 3.4 - uv.x * 2.0 + t * 0.1);
        c = mix(vec3f(0.05, 0.20, 0.30), vec3f(0.10, 0.62, 0.38), a);
        c = mix(c, vec3f(0.34, 0.22, 0.62), b * 0.6);
    }
    return c * (1.0 - u.shade);
}

/// `soft` is the blur size in points.
fn scene(p: vec2f, soft: f32) -> vec3f {
    var c = backdrop(p);
    if u.cover.z > 0.0 && u.has_image > 0.5 {
        let feather = 0.6 / u.pixels + soft * 0.5;
        let inside = 1.0 - smoothstep(-feather, feather, box(p, u.cover, u.cover_radius));
        if inside > 0.0 {
            let texels = f32(textureDimensions(cover_map).x) / u.cover.z;
            let level = log2(max(soft * texels, 1.0));
            let uv = (p - u.cover.xy) / u.cover.zw;
            c = mix(c, textureSampleLevel(cover_map, smooth_sampler, uv, level).rgb, inside);
        }
    }
    return c;
}

/// Several looks around the point, so frost is round and not blocky.
fn frosted(p: vec2f, soft: f32) -> vec3f {
    if soft < 0.5 { return scene(p, 0.0); }
    var sum = scene(p, soft) * 2.0;
    for (var i = 0; i < 8; i++) {
        let angle = f32(i) * 2.399963;
        let reach = soft * sqrt((f32(i) + 0.5) / 8.0) * 1.4;
        sum += scene(p + reach * vec2f(cos(angle), sin(angle)), soft);
    }
    return sum / 10.0;
}

@fragment
fn fs(v: Vertex) -> @location(0) vec4f {
    let p = v.at;
    if u.kind < 0.5 { return vec4f(scene(p, 0.0), 1.0); }

    let d = box(p, u.rect, u.radius);
    // Soft shadow, a little lower than the glass.
    let fall = max(box(p - vec2f(0.0, 5.0), u.rect, u.radius), 0.0);
    let shadow = u.shadow * 0.30 * exp(-fall * 0.13);
    let cover = clamp(0.5 - d * u.pixels, 0.0, 1.0);
    if cover <= 0.0 { return vec4f(0.0, 0.0, 0.0, shadow); }

    let e = 0.5;
    let slope = vec2f(
        box(p + vec2f(e, 0.0), u.rect, u.radius) - box(p - vec2f(e, 0.0), u.rect, u.radius),
        box(p + vec2f(0.0, e), u.rect, u.radius) - box(p - vec2f(0.0, e), u.rect, u.radius));
    let n = slope / max(length(slope), 0.001);
    let depth = max(-d, 0.0);

    // The rim is a lens: the closer to the edge, the more it bends.
    let rim_only = u.kind > 1.5;
    let bevel = select(clamp(min(u.rect.z, u.rect.w) * 0.42, 5.0, 26.0), 12.0, rim_only);
    let t = clamp(1.0 - depth / bevel, 0.0, 1.0);
    if rim_only && t <= 0.0 { return vec4f(0.0); }
    let bend = n * (1.0 - sqrt(max(1.0 - t * t, 0.0))) * bevel * 2.1;
    // The rim is clearer than the middle, like a real edge.
    let soft = u.frost * (1.0 - 0.75 * t);
    var c = frosted(p - bend, soft);
    if t > 0.02 {
        // Colours bend by different amounts.
        c.r = frosted(p - bend * 0.90, soft).r;
        c.b = frosted(p - bend * 1.12, soft).b;
    }

    c = mix(c, u.tint.rgb, u.tint.a);
    c += vec3f(0.035 + 0.10 * u.glow);

    // Light from the top left. It also shows on the far side.
    let facing = dot(n, normalize(vec2f(-0.55, -0.83)));
    let lit = pow(abs(facing), 2.5) * select(0.65, 1.0, facing > 0.0);
    let line = 1.0 - smoothstep(0.3, 1.7, depth);
    c += vec3f(line * (0.10 + 0.62 * lit));
    c += vec3f(t * t * (0.02 + 0.10 * lit));
    // Faint sheen from top to bottom.
    c += vec3f(0.035 * (1.0 - (p.y - u.rect.y) / u.rect.w));

    c = clamp(c, vec3f(0.0), vec3f(1.0));
    if rim_only {
        // Fades into the window, so there is no inner edge.
        let part = cover * smoothstep(0.0, 0.35, t);
        return vec4f(c * part, part);
    }
    return vec4f(c * cover, cover + shadow * (1.0 - cover));
}
