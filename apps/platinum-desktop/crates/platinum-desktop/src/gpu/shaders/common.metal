// Design Lab GPU specimens: helpers shared by the host passes. Compiled at
// runtime once per Metal device (Platinum, original).

#include <metal_stdlib>
using namespace metal;

struct HostFullscreenOut {
  float4 position [[position]];
};

// One triangle covering the whole target; `position.xy` in the fragment
// stage is the pixel centre in device pixels, origin at the top left.
vertex HostFullscreenOut host_fullscreen_vertex(uint vertex_id [[vertex_id]]) {
  float2 corner = float2(float((vertex_id << 1u) & 2u), float(vertex_id & 2u));
  return HostFullscreenOut{float4(corner * 2.0 - 1.0, 0.0, 1.0)};
}

// lowbias32, identical to `gpu::sdf::hash` on the CPU.
static uint host_hash(uint x) {
  x ^= x >> 16;
  x *= 0x7feb352du;
  x ^= x >> 15;
  x *= 0x846ca68bu;
  x ^= x >> 16;
  return x;
}

// A uniform value in [0, 1) with 24 exact bits.
static float host_rand01(uint x) {
  return float(host_hash(x) >> 8) * (1.0 / 16777216.0);
}
