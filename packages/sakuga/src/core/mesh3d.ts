import type { CanvasRenderingContext2D } from "impasto";
import { clamp, rnd } from "./math.ts";
import { P } from "./theme.ts";

export interface Mesh3D {
  readonly v: readonly (readonly [number, number, number])[];
  readonly f: readonly (readonly number[])[];
}

export const MESH_CUBE: Mesh3D = {
  v: [
    [-1, -1, -1],
    [1, -1, -1],
    [1, 1, -1],
    [-1, 1, -1],
    [-1, -1, 1],
    [1, -1, 1],
    [1, 1, 1],
    [-1, 1, 1],
  ],
  f: [
    [0, 1, 2, 3],
    [4, 7, 6, 5],
    [0, 4, 5, 1],
    [2, 6, 7, 3],
    [0, 3, 7, 4],
    [1, 5, 6, 2],
  ],
};

export const MESH_FRUSTUM: Mesh3D = {
  v: [
    [-0.64, -0.82, -0.64],
    [0.64, -0.82, -0.64],
    [0.64, -0.82, 0.64],
    [-0.64, -0.82, 0.64],
    [-1.04, 0.92, -1.04],
    [1.04, 0.92, -1.04],
    [1.04, 0.92, 1.04],
    [-1.04, 0.92, 1.04],
  ],
  f: [
    [0, 1, 2, 3],
    [4, 7, 6, 5],
    [0, 4, 5, 1],
    [1, 5, 6, 2],
    [2, 6, 7, 3],
    [3, 7, 4, 0],
  ],
};

export const MESH_PYRAMID: Mesh3D = {
  v: [
    [0.06, -1.25, 0.04],
    [-0.98, 0.72, -0.92],
    [0.96, 0.72, -0.92],
    [0.96, 0.72, 0.94],
    [-0.98, 0.72, 0.94],
  ],
  f: [
    [1, 4, 3, 2],
    [0, 1, 2],
    [0, 2, 3],
    [0, 3, 4],
    [0, 4, 1],
  ],
};

export function rot3(
  v: readonly [number, number, number],
  rx: number,
  ry: number,
  rz: number,
): [number, number, number] {
  let [x, y, z] = v;
  let c = Math.cos(rx);
  let s = Math.sin(rx);
  [y, z] = [y * c - z * s, y * s + z * c];
  c = Math.cos(ry);
  s = Math.sin(ry);
  [x, z] = [x * c + z * s, -x * s + z * c];
  c = Math.cos(rz);
  s = Math.sin(rz);
  [x, y] = [x * c - y * s, x * s + y * c];
  return [x, y, z];
}

export function oblique(): number {
  return (
    (Math.random() < 0.5 ? 1 : -1) * rnd(0.45, 1.05) +
    (Math.random() < 0.5 ? 0 : Math.PI)
  );
}

interface VisibleFace {
  idx: readonly number[];
  zAvg: number;
  lum: number;
}

export function drawPoly3D(
  g: CanvasRenderingContext2D,
  px: number,
  py: number,
  mesh: Mesh3D,
  scale: readonly [number, number, number],
  rot: readonly [number, number, number],
  lw = 1.6,
  { focal = 0, zOff = 0, accent = false } = {},
): void {
  const [sx, sy, sz] = scale;
  const [rx, ry, rz] = rot;
  const tv = mesh.v.map(([vx, vy, vz]) => rot3([vx * sx, vy * sy, vz * sz], rx, ry, rz));
  const pv = tv.map((v): [number, number] => {
    if (!focal) return [px + v[0], py + v[1]];
    const s = focal / Math.max(46, focal - (v[2] + zOff));
    return [px + v[0] * s, py + v[1] * s];
  });

  const vis: VisibleFace[] = [];
  for (const idx of mesh.f) {
    const p0 = tv[idx[0]];
    const p1 = tv[idx[1]];
    const p2 = tv[idx[2]];
    let cx = 0;
    let cy = 0;
    let cz = 0;
    for (const ii of idx) {
      cx += tv[ii][0];
      cy += tv[ii][1];
      cz += tv[ii][2];
    }
    const inv = 1 / idx.length;
    cx *= inv;
    cy *= inv;
    cz *= inv;

    const e1x = p1[0] - p0[0];
    const e1y = p1[1] - p0[1];
    const e1z = p1[2] - p0[2];
    const e2x = p2[0] - p0[0];
    const e2y = p2[1] - p0[1];
    const e2z = p2[2] - p0[2];
    let nx = e1y * e2z - e1z * e2y;
    let ny = e1z * e2x - e1x * e2z;
    let nz = e1x * e2y - e1y * e2x;
    const nl = Math.hypot(nx, ny, nz) || 1;
    nx /= nl;
    ny /= nl;
    nz /= nl;

    if (nx * cx + ny * cy + nz * cz < 0) {
      nx = -nx;
      ny = -ny;
      nz = -nz;
    }
    if (focal) {
      const camDot = nx * -cx + ny * -cy + nz * (focal - (cz + zOff));
      if (camDot <= 0) continue;
    } else if (nz <= 0.04) {
      continue;
    }
    const lum = nx * -0.52 + ny * -0.68 + nz * 0.52;
    vis.push({ idx, zAvg: cz, lum });
  }
  if (vis.length === 0) return;

  const ranked = [...vis].sort((a, b) => b.lum - a.lum);
  const colMap = new Map<VisibleFace, string>();
  if (accent) {
    ranked.forEach((f, i) => colMap.set(f, i === 0 ? P.fill : P.accent));
  } else if (ranked.length === 1) {
    colMap.set(ranked[0], ranked[0].lum > 0.15 ? P.fill : P.shade);
  } else if (ranked.length === 2) {
    colMap.set(ranked[0], ranked[0].lum > 0.05 ? P.fill : P.shade);
    colMap.set(ranked[1], ranked[1].lum < -0.15 ? P.shadeDeep : P.shade);
    if (colMap.get(ranked[0]) === colMap.get(ranked[1])) {
      colMap.set(ranked[1], P.shadeDeep);
    }
  } else {
    ranked.forEach((f, i) => {
      const col =
        i === 0
          ? f.lum > -0.1
            ? P.fill
            : P.shade
          : i === ranked.length - 1
            ? P.shadeDeep
            : f.lum > 0.36
              ? P.fill
              : f.lum < -0.25
                ? P.shadeDeep
                : P.shade;
      colMap.set(f, col);
    });
  }

  vis.sort((a, b) => a.zAvg - b.zAvg);
  const pScale = focal ? clamp(focal / Math.max(60, focal - zOff), 0.72, 1.48) : 1;
  g.save();
  g.lineJoin = "round";
  g.lineCap = "round";
  for (const f of vis) {
    g.beginPath();
    for (let q = 0; q < f.idx.length; q++) {
      const pt = pv[f.idx[q]];
      if (q === 0) g.moveTo(pt[0], pt[1]);
      else g.lineTo(pt[0], pt[1]);
    }
    g.closePath();
    g.fillStyle = colMap.get(f) ?? P.shade;
    g.fill();
    g.strokeStyle = P.ink;
    g.lineWidth = lw * pScale;
    g.stroke();
  }
  g.restore();
}
