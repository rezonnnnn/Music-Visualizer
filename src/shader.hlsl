// Each column is a capsule with round ends, brightest at its top and fading towards its foot. Edges are
// anti-aliased from the capsule's distance field. Nothing else is drawn: no frame, no background, no text.
// Every pixel is written, empty ones too: the target still holds an older frame and is not cleared.
// Compiled by build.rs, so the app ships bytecode. The cbuffer must match `Constants` in src/gfx.rs.
cbuffer C : register(b0) {
    float4 bars[48]; // two columns each: height in pixels, brightness at the top
    float4 accent;   // rgb, master opacity
    float4 grid;     // left edge of the first column, column pitch, bar radius, foot of the bars
    float4 state;    // columns, how far the row has opened from its middle (0 to 1)
};

float4 VS(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3.0 : -1.0, id == 2 ? -3.0 : 1.0, 0, 1);
}

float4 PS(float4 pos : SV_Position) : SV_Target {
    float2 p = pos.xy;
    float cols = state.x, r = grid.z;
    float c = clamp(floor((p.x - grid.x) / grid.y), 0, cols - 1);
    uint ci = (uint)c;
    float2 bar = (ci & 1) ? bars[ci >> 1].zw : bars[ci >> 1].xy;
    float top = grid.w - bar.x;
    float2 q = float2(p.x - grid.x - (c + 0.5) * grid.y, p.y - clamp(p.y, top + r, grid.w - r));
    float cover = saturate(0.5 - (length(q) - r));
    // the row opens from the middle outwards when music starts, and closes the same way
    float open = smoothstep(0, 1, state.y * 1.6 - abs((c + 0.5) / cols * 2 - 1) * 0.6);
    float a = cover * lerp(bar.y, 0.18, saturate((p.y - top) / bar.x)) * accent.a * open;
    // half a step of fixed noise hides the bands an 8-bit fade shows on a tall bar
    a = saturate(a + (frac(52.9829189 * frac(dot(p, float2(0.06711056, 0.00583715)))) - 0.5) / 255 * cover);
    return float4(accent.rgb * a, a);
}
