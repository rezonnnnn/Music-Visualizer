// Each column is a capsule with round ends, brightest at its top and fading towards its foot. Edges are
// anti-aliased from the capsule's distance field. Nothing else is drawn: no frame, no background, no text.
// Compiled by build.rs, so the app ships bytecode. The cbuffer must match `Constants` in src/gfx.rs.
cbuffer C : register(b0) {
    float4 levels[24];
    float4 accent;  // rgb, master opacity
    float4 dims;    // width, height, bars top, bars height
    float4 grid;    // columns, dpi scale
};

float4 VS(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3.0 : -1.0, id == 2 ? -3.0 : 1.0, 0, 1);
}

float4 PS(float4 pos : SV_Position) : SV_Target {
    float2 p = pos.xy;
    float cols = grid.x, cw = dims.x / cols;
    float c = clamp(floor(p.x / cw), 0, cols - 1);
    uint ci = (uint)c;
    float v = levels[ci >> 2][ci & 3];
    float bw = max(2 * grid.y, cw * 0.42), r = bw * 0.5;
    float hh = max(bw, v * dims.w), yb = dims.z + dims.w, y0 = yb - hh;
    float2 q = float2(p.x - (c + 0.5) * cw, p.y - clamp(p.y, y0 + r, yb - r));
    float a = saturate(0.5 - (length(q) - r)) * lerp(0.55 + 0.4 * v, 0.18, saturate((p.y - y0) / hh)) * accent.a;
    return float4(accent.rgb * a, a);
}
