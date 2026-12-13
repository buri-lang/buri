package main

import (
	"fmt"
	"math"
)

type Vec struct{ x, y, z float64 }

func (a Vec) add(b Vec) Vec       { return Vec{a.x + b.x, a.y + b.y, a.z + b.z} }
func (a Vec) sub(b Vec) Vec       { return Vec{a.x - b.x, a.y - b.y, a.z - b.z} }
func (a Vec) scale(s float64) Vec { return Vec{a.x * s, a.y * s, a.z * s} }
func (a Vec) dot(b Vec) float64   { return a.x*b.x + a.y*b.y + a.z*b.z }
func (a Vec) norm() Vec           { return a.scale(1.0 / math.Sqrt(a.dot(a))) }

type Sphere struct {
	center Vec
	radius float64
	color  Vec
	refl   float64
}

var light = Vec{-20, 30, -25}

var seed int64 = 42

func rnd() float64 {
	seed = seed * 48271 % 2147483647
	return float64(seed) / 2147483647.0
}

func intersect(s *Sphere, o, d Vec) float64 {
	oc := o.sub(s.center)
	b := oc.dot(d)
	c := oc.dot(oc) - s.radius*s.radius
	disc := b*b - c
	if disc < 0 {
		return -1
	}
	sq := math.Sqrt(disc)
	t := -b - sq
	if t < 1e-4 {
		t = -b + sq
	}
	if t < 1e-4 {
		return -1
	}
	return t
}

func trace(spheres []Sphere, o, d Vec, depth int) Vec {
	best := 1e30
	var hit *Sphere
	for i := range spheres {
		t := intersect(&spheres[i], o, d)
		if t > 0 && t < best {
			best = t
			hit = &spheres[i]
		}
	}
	if hit == nil {
		return Vec{0.6, 0.7, 0.9}.scale(0.5 + 0.5*d.y)
	}
	s := hit
	p := o.add(d.scale(best))
	n := p.sub(s.center).norm()
	tl := light.sub(p)
	dist := math.Sqrt(tl.dot(tl))
	l := tl.scale(1.0 / dist)
	diff := math.Max(n.dot(l), 0)
	if diff > 0 {
		for i := range spheres {
			if t := intersect(&spheres[i], p, l); t > 0 && t < dist {
				diff = 0
				break
			}
		}
	}
	col := s.color.scale(0.1 + 0.9*diff)
	if depth < 3 && s.refl > 0 {
		r := d.sub(n.scale(2 * d.dot(n)))
		col = col.scale(1 - s.refl).add(trace(spheres, p, r, depth+1).scale(s.refl))
	}
	return col
}

func clamp(x float64) float64 { return math.Min(math.Max(x, 0), 1) }

func main() {
	spheres := []Sphere{{Vec{0, -1000, 0}, 1000, Vec{0.5, 0.5, 0.5}, 0.1}}
	for i := 1; i < 41; i++ {
		r := 0.3 + 0.7*rnd()
		x := -10 + 20*rnd()
		z := -5 + 20*rnd()
		cr := rnd()
		cg := rnd()
		cb := rnd()
		refl := 0.5 * rnd()
		spheres = append(spheres, Sphere{Vec{x, r, z}, r, Vec{cr, cg, cb}, refl})
	}
	w, h, ss := 800, 600, 2
	eye := Vec{0, 2, -10}
	var sum Vec
	for y := 0; y < h*ss; y++ {
		for x := 0; x < w*ss; x++ {
			px := ((float64(x)+0.5)/float64(w*ss)*2 - 1) * 0.7 * float64(w) / float64(h)
			py := (1 - (float64(y)+0.5)/float64(h*ss)*2) * 0.7
			c := trace(spheres, eye, Vec{px, py - 0.1, 1}.norm(), 0)
			sum = sum.add(Vec{clamp(c.x), clamp(c.y), clamp(c.z)})
		}
	}
	n := float64(w * h * ss * ss)
	fmt.Printf("%.4f %.4f %.4f\n", sum.x/n, sum.y/n, sum.z/n)
}
