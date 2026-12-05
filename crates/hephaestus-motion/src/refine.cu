extern "C" __global__ void refine(const unsigned char *reference, const unsigned char *current,
                                   int width, int height, const float *features, float *output, int count) {
    int id = blockIdx.x * blockDim.x + threadIdx.x;
    if (id >= count) return;
    const float *p = features + 8 * id;
    float x = p[2], y = p[3];
    float determinant = p[4] * p[7] - p[5] * p[6];
    int anchor_x = (int)(x + .5f);
    int anchor_y = (int)(y + .5f);
    bool valid = fabsf(determinant) >= 1e-5f && x >= 6 && y >= 6 && x < width - 7 && y < height - 7;
    if (valid) {
        float a = p[7] / determinant, b = -p[6] / determinant;
        float c = -p[5] / determinant, d = p[4] / determinant;
        for (int iteration = 0; iteration < 6; iteration++) {
            float xx = 0, yy = 0, xy = 0, xr = 0, yr = 0, sx = 0, sy = 0, sr = 0, sse = 0;
            int n = 0;
            for (int j = anchor_y - 4; j <= anchor_y + 4; j++) {
                for (int i = anchor_x - 4; i <= anchor_x + 4; i++) {
                    float u = p[0] + a * (i - x) + b * (j - y);
                    float v = p[1] + c * (i - x) + d * (j - y);
                    if (u < 1 || v < 1 || u >= width - 2 || v >= height - 2) continue;
                    int k = (int)v * width + (int)u;
                    float fx = u - (int)u, fy = v - (int)v;
                    float r0 = reference[k], r1 = reference[k + 1];
                    float r2 = reference[k + width], r3 = reference[k + width + 1];
                    float rx = (1 - fy) * (r1 - r0) + fy * (r3 - r2);
                    float ry = (1 - fx) * (r2 - r0) + fx * (r3 - r1);
                    float gx = rx * a + ry * c, gy = rx * b + ry * d;
                    float r = (1 - fy) * (r0 + fx * (r1 - r0)) + fy * (r2 + fx * (r3 - r2)) - current[j * width + i];
                    xx += gx * gx; yy += gy * gy; xy += gx * gy; xr += gx * r; yr += gy * r;
                    sx += gx; sy += gy; sr += r; sse += r * r; n++;
                }
            }
            if (n < 50 || (sse - sr * sr / n) / n > 625.f) { valid = false; break; }
            xx -= sx * sx / n; yy -= sy * sy / n; xy -= sx * sy / n;
            xr -= sx * sr / n; yr -= sy * sr / n;
            float det = xx * yy - xy * xy;
            if (det < 100) { valid = false; break; }
            float dx = (yy * xr - xy * yr) / det, dy = (xx * yr - xy * xr) / det;
            x += dx; y += dy;
            if ((x - p[2]) * (x - p[2]) + (y - p[3]) * (y - p[3]) >= 2.25f) { valid = false; break; }
            if (dx * dx + dy * dy < 1e-6f) break;
        }
    }
    output[3 * id] = x;
    output[3 * id + 1] = y;
    output[3 * id + 2] = valid ? 1.f : 0.f;
}
