package dev.blazer.files.ui.holo

/**
 * The AGSL pass (API 33+), a deliberately small subset of the dock shader:
 * upward scan lines, a light bar sweeping up, a slow shimmer.  Strict ES2-like
 * on purpose — no const arrays, no loops, no texture sampling — because AGSL
 * rejects those and a rejected shader must never take the list down with it.
 *
 * The same pass has a plain-Canvas fallback in [HoloLayer] for API < 33 and for
 * a device that refuses to compile it.
 */
object HoloShader {

    val SOURCE = """
        uniform float2 iResolution;
        uniform float iTime;
        uniform float iStrength;
        layout(color) uniform half4 iTint;

        half4 main(float2 c) {
            float y = c.y;
            // Upward scan lines (the dock's SCAN_SPEED 38 px/s, here 30).
            float scan = 0.5 + 0.5 * sin((y + iTime * 30.0) * 1.2);
            float line = pow(scan, 8.0);
            // A light bar sweeping up through the pane every 3.2 s.
            float ph = fract(iTime / 3.2);
            float sweepY = iResolution.y * (1.15 - ph * 1.4);
            float sweep = exp(-abs(y - sweepY) / 12.0);
            // Slow shimmer, no noise texture.
            float shimmer = 0.5 + 0.5 * sin(iTime * 7.0 + c.x * 0.02);
            // Scan lines subtract light (near-black), the sweep adds the tint.
            half3 col = mix(half3(0.0), iTint.rgb, half(sweep));
            float a = iStrength * (line * 0.55 + sweep * 0.45) * (0.8 + 0.2 * shimmer);
            return half4(col, half(a));
        }
    """.trimIndent()

    /** Uniform names, asserted by a unit test so the Java side cannot drift. */
    val uniforms: List<String> = listOf("iResolution", "iTime", "iStrength", "iTint")
}
