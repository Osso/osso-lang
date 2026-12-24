// Five bodies that attract each other.
struct Body {
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    mass: f64,
}

fn body(n: i64) -> Body {
    let f = n as f64;
    Body {
        x: f * 3.0,
        y: f * f - 5.0,
        z: 2.0 - f,
        vx: 0.1 * f,
        vy: 0.3 - 0.1 * f,
        vz: 0.05 * f,
        mass: 1.0 + f,
    }
}

fn advance(bodies: &mut [Body], dt: f64) {
    let count = bodies.len();
    for i in 0..count {
        for j in i + 1..count {
            let dx = bodies[i].x - bodies[j].x;
            let dy = bodies[i].y - bodies[j].y;
            let dz = bodies[i].z - bodies[j].z;
            let square = dx * dx + dy * dy + dz * dz + 0.01;
            let force = dt / (square * square.sqrt());
            let here = bodies[i].mass * force;
            let there = bodies[j].mass * force;
            bodies[i].vx -= dx * there;
            bodies[i].vy -= dy * there;
            bodies[i].vz -= dz * there;
            bodies[j].vx += dx * here;
            bodies[j].vy += dy * here;
            bodies[j].vz += dz * here;
        }
    }
    for body in bodies {
        body.x += dt * body.vx;
        body.y += dt * body.vy;
        body.z += dt * body.vz;
    }
}

fn main() {
    let mut bodies: Vec<Body> = (0..5).map(body).collect();
    for _ in 0..1_000_000 {
        advance(&mut bodies, 0.001);
    }
    for body in bodies {
        println!("{}", (body.x * 1_000_000.0).round() as i64);
    }
}
