(Path2D, [width, height, operations, sharedStroke, strokeOnly]) => {
  const caps = ["butt", "round", "square"];
  const joins = ["miter", "round", "bevel"];
  if (strokeOnly) operations = operations.map(path => [path]);
  let paths;
  return {
    width,
    height,
    draw(ctx, { color, opacity = 1 } = {}) {
      if (Array.isArray(color)) color = `rgba(${color[0]},${color[1]},${color[2]},${color[3] / 255})`;
      paths ??= operations.map(([path]) => new Path2D(path));
      const alpha = ctx.globalAlpha * opacity;
      function brush(paint) {
        if (typeof paint === "string") return paint;
        if (typeof paint[0] === "string") return color ?? paint[0];
        const gradient = paint[0] === 0
          ? ctx.createLinearGradient(paint[1], paint[2], paint[3], paint[4])
          : ctx.createRadialGradient(paint[1], paint[2], 0, paint[3], paint[4], paint[5]);
        for (const [offset, value] of paint.at(-1)) gradient.addColorStop(offset, value);
        return gradient;
      }
      function strokePath(path, [paint, opacity, width, cap, join, miter, dash, offset]) {
        ctx.globalAlpha = alpha * opacity;
        ctx.strokeStyle = brush(paint);
        ctx.lineWidth = width;
        ctx.lineCap = caps[cap];
        ctx.lineJoin = joins[join];
        ctx.miterLimit = miter;
        ctx.setLineDash(dash ?? []);
        ctx.lineDashOffset = offset ?? 0;
        ctx.stroke(path);
      }
      ctx.save();
      try {
        for (const [index, [, fill, localStroke, transform, strokeFirst]] of operations.entries()) {
          const path = paths[index];
          const stroke = localStroke ?? sharedStroke;
          if (transform) ctx.save();
          try {
            if (transform) ctx.transform(...transform);
            if (strokeFirst && stroke) strokePath(path, stroke);
            if (fill) {
              ctx.globalAlpha = alpha * fill[1];
              ctx.fillStyle = brush(fill[0]);
              ctx.fill(path, fill[2] ? "evenodd" : "nonzero");
            }
            if (!strokeFirst && stroke) strokePath(path, stroke);
          } finally {
            if (transform) ctx.restore();
          }
        }
      } finally {
        ctx.restore();
      }
    },
  };
}
