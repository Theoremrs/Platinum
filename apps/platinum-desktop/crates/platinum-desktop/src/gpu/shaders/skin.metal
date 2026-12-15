// Static shader skin (GPU-003), Platinum original: a rounded panel with a
// soft sheen, a hairline rim and fixed-seed grain, in colors the host takes
// from the active theme. Encoded only when its size or parameters change.

struct SkinParams {
  float2 size;      // device pixels
  float scale;      // device pixels per point
  float radius;     // points
  float4 base;      // straight alpha
  float4 highlight;
  float4 rim;
  uint seed;
  float grain;
  float2 pad;
};

fragment float4 skin_fragment(HostFullscreenOut input [[stage_in]],
                              constant SkinParams &params [[buffer(0)]]) {
  float2 pixel = input.position.xy;
  float2 pos = pixel / params.scale;
  float2 size = params.size / params.scale;
  float2 half_size = size * 0.5;
  float k = min(params.radius, min(half_size.x, half_size.y));
  float2 q = abs(pos - half_size) - (half_size - float2(k, k));
  float d = min(max(q.x, q.y), 0.0) + length(max(q, float2(0.0))) - k;
  float coverage = clamp(0.5 - d * params.scale, 0.0, 1.0);

  float sheen = pow(saturate(1.0 - pos.y / max(size.y, 1.0)), 3.0) * 0.6;
  float4 color = mix(params.base, params.highlight, sheen);
  uint cell = uint(pixel.x) + host_hash(uint(pixel.y) ^ params.seed);
  float noise = (host_rand01(cell) - 0.5) * params.grain;
  color.rgb = saturate(color.rgb + noise);

  float rim = clamp(0.5 - (abs(d + 0.5) - 0.5) * params.scale, 0.0, 1.0) * params.rim.a;
  color.rgb = mix(color.rgb, params.rim.rgb, rim);

  float alpha = color.a * coverage;
  return float4(color.rgb * alpha, alpha);
}
