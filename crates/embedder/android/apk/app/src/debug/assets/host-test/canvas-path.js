import { Canvas, View, mount } from "impasto";

mount(() => View({
  children: Canvas({
    style: { width: 128, height: 96 },
    draw(ctx) {
      ctx.strokeStyle = "#20e090";
      ctx.lineWidth = 4;
      ctx.lineCap = "round";
      ctx.beginPath();
      ctx.moveTo(8, 72);
      ctx.quadraticCurveTo(24, 4, 48, 32);
      ctx.quadraticCurveTo(72, 66, 112, 16);
      ctx.stroke();
    },
  }),
}));
