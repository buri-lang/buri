#include <math.h>
#include <stdio.h>

typedef struct { double x, y, z; } Vec;
typedef struct { Vec center; double radius; Vec color; double refl; } Sphere;

static Vec v(double x, double y, double z) { return (Vec){x, y, z}; }
static Vec add(Vec a, Vec b) { return v(a.x + b.x, a.y + b.y, a.z + b.z); }
static Vec sub(Vec a, Vec b) { return v(a.x - b.x, a.y - b.y, a.z - b.z); }
static Vec scale(Vec a, double s) { return v(a.x * s, a.y * s, a.z * s); }
static Vec mul(Vec a, Vec b) { return v(a.x * b.x, a.y * b.y, a.z * b.z); }
static double dot(Vec a, Vec b) { return a.x * b.x + a.y * b.y + a.z * b.z; }
static Vec norm(Vec a) { return scale(a, 1.0 / sqrt(dot(a, a))); }

#define NS 41
static Sphere spheres[NS];
static const Vec LIGHT = {-20, 30, -25};

static long seed = 42;
static double rnd(void) {
    seed = seed * 48271 % 2147483647;
    return (double)seed / 2147483647.0;
}

static double intersect(const Sphere *s, Vec o, Vec d) {
    Vec oc = sub(o, s->center);
    double b = dot(oc, d);
    double c = dot(oc, oc) - s->radius * s->radius;
    double disc = b * b - c;
    if (disc < 0) return -1;
    double sq = sqrt(disc);
    double t = -b - sq;
    if (t < 1e-4) t = -b + sq;
    return t < 1e-4 ? -1 : t;
}

static Vec trace(Vec o, Vec d, int depth) {
    double best = 1e30;
    int hit = -1;
    for (int i = 0; i < NS; i++) {
        double t = intersect(&spheres[i], o, d);
        if (t > 0 && t < best) { best = t; hit = i; }
    }
    if (hit < 0) return scale(v(0.6, 0.7, 0.9), 0.5 + 0.5 * d.y);
    const Sphere *s = &spheres[hit];
    Vec p = add(o, scale(d, best));
    Vec n = norm(sub(p, s->center));
    Vec tl = sub(LIGHT, p);
    double dist = sqrt(dot(tl, tl));
    Vec l = scale(tl, 1.0 / dist);
    double diff = dot(n, l);
    if (diff < 0) diff = 0;
    if (diff > 0) {
        for (int i = 0; i < NS; i++) {
            double t = intersect(&spheres[i], p, l);
            if (t > 0 && t < dist) { diff = 0; break; }
        }
    }
    Vec col = scale(s->color, 0.1 + 0.9 * diff);
    if (depth < 3 && s->refl > 0) {
        Vec r = sub(d, scale(n, 2 * dot(d, n)));
        col = add(scale(col, 1 - s->refl), scale(trace(p, r, depth + 1), s->refl));
    }
    return col;
}

static double clamp(double x) { return x < 0 ? 0 : x > 1 ? 1 : x; }

int main(void) {
    spheres[0] = (Sphere){v(0, -1000, 0), 1000, v(0.5, 0.5, 0.5), 0.1};
    for (int i = 1; i < NS; i++) {
        double r = 0.3 + 0.7 * rnd();
        double x = -10 + 20 * rnd();
        double z = -5 + 20 * rnd();
        Vec color = v(rnd(), rnd(), rnd());
        double refl = 0.5 * rnd();
        spheres[i] = (Sphere){v(x, r, z), r, color, refl};
    }
    int w = 800, h = 600, ss = 2;
    Vec eye = v(0, 2, -10);
    Vec sum = v(0, 0, 0);
    for (int y = 0; y < h * ss; y++) {
        for (int x = 0; x < w * ss; x++) {
            double px = ((x + 0.5) / (w * ss) * 2 - 1) * 0.7 * w / h;
            double py = (1 - (y + 0.5) / (h * ss) * 2) * 0.7;
            Vec c = trace(eye, norm(v(px, py - 0.1, 1)), 0);
            sum = add(sum, v(clamp(c.x), clamp(c.y), clamp(c.z)));
        }
    }
    double n = (double)w * h * ss * ss;
    printf("%.4f %.4f %.4f\n", sum.x / n, sum.y / n, sum.z / n);
    return 0;
}
