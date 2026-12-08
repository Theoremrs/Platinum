// SDF material interpreter (GPU-004).
//
// Translated from Makepad's `Sdf2d` and `GaussShadow`
// (draw/src/shader/sdf.rs, https://github.com/makepad/makepad at commit
// 15cf31c3a0f67f762acf7c382b8322554b6415d3, source sha256
// 6942529cf3f5d198ee9a681e8a6ca75dcab0dbabdb94514257f95eba67e9a183).
// Makepad is MIT licensed, Copyright (c) 2023 Makepad B.V. GaussShadow in that
// file is itself "ported from
// https://madebyevan.com/shaders/fast-rounded-rectangle-shadows/", CC0.
//
// Translated kernels: viewport_px, calc_blur, fill_keep_premul/fill, stroke,
// glow, union, intersect, subtract, gloop, blend, circle, box, box_all, rect,
// GaussShadow::rounded_box_shadow and clear. Original to Platinum: the stack
// program interpreter loop, the op encoding and the checker/grain patterns.
// `gpu::sdf` holds the CPU reference this kernel is compared against; keep the
// two in step.

constant uint SDF_CIRCLE = 1;
constant uint SDF_RECT = 2;
constant uint SDF_BOX = 3;
constant uint SDF_BOX_ALL = 4;
constant uint SDF_UNION = 10;
constant uint SDF_INTERSECT = 11;
constant uint SDF_SUBTRACT = 12;
constant uint SDF_GLOOP = 13;
constant uint SDF_BLEND = 14;
constant uint SDF_FILL = 20;
constant uint SDF_STROKE = 21;
constant uint SDF_GLOW = 22;
constant uint SDF_PATTERN = 23;
constant uint SDF_SHADOW = 30;
constant uint SDF_CLEAR = 31;
constant uint SDF_STACK_DEPTH = 16;

struct SdfHeader {
  uint op_count;
  float scale;
  float2 pad;
};

struct SdfOp {
  uint code;
  uint pad0;
  uint pad1;
  uint pad2;
  float4 a;
  float4 b;
  float4 c;
};

struct Sdf2d {
  float2 pos;
  float4 result;
  float blur;
  float aa;
  float edge;
  float scale_factor;
};

static Sdf2d sdf_viewport_px(float2 pos, float px) {
  Sdf2d s;
  s.pos = pos;
  s.result = float4(0.0);
  s.blur = 0.00001;
  s.aa = px;
  s.edge = 0.5;
  s.scale_factor = 1.0;
  return s;
}

static float sdf_calc_blur(thread const Sdf2d &s, float w) {
  float wa = clamp(s.edge - w * s.aa, 0.0, 1.0);
  float wb = 1.0;
  if (s.blur > 0.001) {
    wb = clamp(-w / s.blur, 0.0, 1.0);
  }
  return wa * wb;
}

static float4 sdf_premul(float4 c) { return float4(c.rgb * c.a, c.a); }

static void sdf_over(thread Sdf2d &s, float4 source, float f) {
  s.result = source * f + s.result * (1.0 - source.a * f);
}

static float sdf_circle(thread const Sdf2d &s, float x, float y, float r) {
  float2 c = s.pos - float2(x, y);
  float len = sqrt(c.x * c.x + c.y * c.y);
  return (len - r) / s.scale_factor;
}

static float sdf_rect(thread const Sdf2d &s, float x, float y, float w, float h) {
  float2 sz = float2(w, h) * 0.5;
  float2 d = abs(float2(x, y) - s.pos + sz) - sz;
  float2 dm = min(d, float2(0.0));
  return max(dm.x, dm.y) + length(max(d, float2(0.0)));
}

static float sdf_box(thread const Sdf2d &s, float x, float y, float w, float h, float r) {
  float2 p = s.pos - float2(x, y);
  float2 sz = float2(0.5 * w, 0.5 * h);
  float k = min(2.0 * r, min(sz.x, sz.y));
  float2 q = abs(p - sz) - (sz - float2(k, k));
  float2 bp = max(q, float2(0.0));
  return (min(max(q.x, q.y), 0.0) + length(bp) - k) / s.scale_factor;
}

static float sdf_box_corner(float2 p, float2 sz, float radius) {
  float k = min(2.0 * radius, min(sz.x, sz.y));
  float2 q = p + float2(k, k);
  return min(max(q.x, q.y), 0.0) + length(max(q, float2(0.0))) - k;
}

static float sdf_box_all(thread const Sdf2d &s, float x, float y, float w, float h, float4 radii) {
  float2 sz = float2(0.5 * w, 0.5 * h);
  float2 p_r = s.pos - float2(x, y);
  float2 p = abs(p_r - sz) - sz;
  float d_lt = sdf_box_corner(p, sz, radii.x);
  float d_rt = sdf_box_corner(p, sz, radii.y);
  float d_rb = sdf_box_corner(p, sz, radii.z);
  float d_lb = sdf_box_corner(p, sz, radii.w);
  float below = step(0.5 * h, p_r.y);
  return mix(mix(d_lt, d_lb, below), mix(d_rt, d_rb, below), step(0.5 * w, p_r.x)) /
         s.scale_factor;
}

// GaussShadow, ported by Makepad from madebyevan.com (CC0).
static float gauss_gaussian(float x, float sigma) {
  float pi = 3.141592653589793;
  return exp(-(x * x) / (2.0 * sigma * sigma)) / (sqrt(2.0 * pi) * sigma);
}

static float gauss_erf(float x0) {
  float s = sign(x0);
  float a = abs(x0);
  float x1 = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
  x1 *= x1;
  return s - s / (x1 * x1);
}

static float gauss_rounded_box_shadow_x(float x, float y, float sigma, float corner,
                                        float2 half_size) {
  float delta = min(half_size.y - corner - abs(y), 0.0);
  float curved = half_size.x - corner + sqrt(max(0.0, corner * corner - delta * delta));
  float scale = sqrt(0.5) / sigma;
  float integral_x = 0.5 + 0.5 * gauss_erf((x - curved) * scale);
  float integral_y = 0.5 + 0.5 * gauss_erf((x + curved) * scale);
  return integral_y - integral_x;
}

static float gauss_rounded_box_shadow(float2 lower, float2 upper, float2 point, float sigma,
                                      float corner) {
  float2 center = (lower + upper) * 0.5;
  float2 half_size = (upper - lower) * 0.5;
  point = point - center;
  float low = point.y - half_size.y;
  float high = point.y + half_size.y;
  float start = clamp(-3.0 * sigma, low, high);
  float end = clamp(3.0 * sigma, low, high);
  float stp = (end - start) / 4.0;
  float y = start + stp * 0.5;
  float value = 0.0;
  for (int i = 0; i < 4; i++) {
    value += gauss_rounded_box_shadow_x(point.x, point.y - y, sigma, corner, half_size) *
             gauss_gaussian(y, sigma) * stp;
    y += stp;
  }
  return value;
}

static float sdf_pattern(uint source, float cell, float2 pos, float px) {
  if (source == 0u) {
    float ix = floor(pos.x / cell);
    float iy = floor(pos.y / cell);
    float sum = ix + iy;
    return (sum - 2.0 * floor(sum / 2.0)) < 0.5 ? 1.0 : 0.0;
  }
  uint ix = uint(max(floor(pos.x * px / cell), 0.0));
  uint iy = uint(max(floor(pos.y * px / cell), 0.0));
  uint h = host_hash(ix + host_hash(iy));
  return float(h >> 8) * (1.0 / 16777216.0);
}

fragment float4 sdf_material_fragment(HostFullscreenOut input [[stage_in]],
                                      constant SdfHeader &header [[buffer(0)]],
                                      constant SdfOp *ops [[buffer(1)]]) {
  float px = header.scale;
  float2 pos = input.position.xy / px;
  Sdf2d s = sdf_viewport_px(pos, px);
  float stack[SDF_STACK_DEPTH];
  uint top = 0;
  for (uint i = 0; i < header.op_count; i++) {
    SdfOp op = ops[i];
    float4 a = op.a;
    switch (op.code) {
    case SDF_CIRCLE:
      stack[top++] = sdf_circle(s, a.x, a.y, a.z);
      break;
    case SDF_RECT:
      stack[top++] = sdf_rect(s, a.x, a.y, a.z, a.w);
      break;
    case SDF_BOX:
      stack[top++] = sdf_box(s, a.x, a.y, a.z, a.w, op.b.x);
      break;
    case SDF_BOX_ALL:
      stack[top++] = sdf_box_all(s, a.x, a.y, a.z, a.w, op.b);
      break;
    case SDF_UNION:
    case SDF_INTERSECT:
    case SDF_SUBTRACT:
    case SDF_GLOOP:
    case SDF_BLEND: {
      float dist = stack[top - 1];
      float old_shape = stack[top - 2];
      top -= 1;
      float shape;
      if (op.code == SDF_UNION) {
        shape = min(dist, old_shape);
      } else if (op.code == SDF_INTERSECT) {
        shape = max(dist, old_shape);
      } else if (op.code == SDF_SUBTRACT) {
        shape = max(-dist, old_shape);
      } else if (op.code == SDF_GLOOP) {
        float k = a.x;
        float h = clamp(0.5 + 0.5 * (old_shape - dist) / k, 0.0, 1.0);
        shape = mix(old_shape, dist, h) - k * h * (1.0 - h);
      } else {
        shape = mix(old_shape, dist, a.x);
      }
      stack[top - 1] = shape;
      break;
    }
    case SDF_FILL: {
      float shape = stack[--top];
      s.blur = op.b.x > 0.0 ? op.b.x : 0.00001;
      float f = sdf_calc_blur(s, shape);
      sdf_over(s, sdf_premul(a), f);
      s.blur = 0.00001;
      break;
    }
    case SDF_STROKE: {
      float shape = stack[--top];
      float f = sdf_calc_blur(s, abs(shape) - op.b.x / s.scale_factor);
      sdf_over(s, sdf_premul(a), f);
      break;
    }
    case SDF_GLOW: {
      float shape = stack[--top];
      float f = sdf_calc_blur(s, abs(shape) - op.b.x / s.scale_factor);
      float4 source = sdf_premul(a);
      s.result = float4(s.result.rgb + source.rgb * f, s.result.a);
      break;
    }
    case SDF_PATTERN: {
      float shape = stack[--top];
      float f = sdf_calc_blur(s, shape) * sdf_pattern(uint(op.b.x), op.b.y, pos, px);
      sdf_over(s, sdf_premul(a), f);
      break;
    }
    case SDF_SHADOW: {
      float2 lower = a.xy;
      float2 upper = a.xy + a.zw;
      float mask = gauss_rounded_box_shadow(lower, upper, pos, op.b.y, op.b.x);
      sdf_over(s, sdf_premul(op.c), mask);
      break;
    }
    case SDF_CLEAR:
      s.result = float4(a.rgb * a.a + s.result.rgb * (1.0 - a.a), a.a);
      break;
    default:
      break;
    }
  }
  return s.result;
}
