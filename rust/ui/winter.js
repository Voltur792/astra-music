"use strict";

// Keep the centre of Astra clear for chat, and draw the decorations only on resize.
class WinterScene {
  constructor(canvas) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.motion = matchMedia('(prefers-reduced-motion: reduce)');
    this.motion.addEventListener('change', () => this.resize());
    window.addEventListener('resize', () => this.resize());
    this.lights = [];
    this.flakes = [];
  }

  setEnabled(enabled) {
    if (this.canvas.hidden === !enabled) return;
    this.canvas.hidden = !enabled;
    if (enabled) this.resize();
    else {
      this.canvas.width = 0;
      this.scene = null;
      this.flakes = [];
      this.lights = [];
    }
  }

  resize() {
    if (this.canvas.hidden) return;
    const w = this.canvas.clientWidth;
    const h = this.canvas.clientHeight;
    if (!w || !h) return;
    this.width = w;
    this.height = h;
    this.lights = [];
    const ratio = Math.min(1.5, window.devicePixelRatio || 1, Math.sqrt(3200000 / (w*h)));
    const scene = document.createElement('canvas');
    scene.width = this.canvas.width = Math.round(w * ratio);
    scene.height = this.canvas.height = Math.round(h * ratio);
    const c = scene.getContext('2d');
    c.scale(ratio, ratio);
    this.ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    this.scene = scene;
    const size = Math.min(w * .155, h * .255, 240);
    if (w >= 520 && h >= 360) {
      this.tree(c, size * .5, h - 40, size);
      this.tree(c, w - size * .49, h - 40, size * .91);
    }
    if (w >= 680 && h >= 420) {
      this.garland(c, 0, w * .26, 1);
      this.garland(c, w, w * .26, -1);
    }
    this.flakes = Array.from({length: Math.min(150, Math.round(w*h / 10000))}, () => ({
      x: Math.random() * w, y: Math.random() * h, radius: .7 + Math.random() * 1.7,
      speed: 10 + Math.random() * 20, drift: 6 + Math.random() * 15, phase: Math.random() * 6.28
    }));
    this.last = 0;
    this.draw(0);
  }

  star(c, x, y, radius) {
    c.beginPath();
    for (let i = 0; i < 10; i++) {
      const angle = i * Math.PI / 5 - Math.PI / 2;
      const r = i % 2 ? radius * .46 : radius;
      c.lineTo(x + Math.cos(angle) * r, y + Math.sin(angle) * r);
    }
    c.closePath();
    c.fillStyle = '#ffdf86';
    c.fill();
    c.strokeStyle = '#fff6d5';
    c.lineWidth = 1;
    c.stroke();
  }

  garland(c, start, length, direction) {
    const path = t => [start + direction * length * t, 82 + 38 * Math.sin(Math.PI * t) + 10 * t];
    c.strokeStyle = '#77908a';
    c.lineWidth = 1.5;
    c.beginPath();
    for (let i = 0; i <= 50; i++) c.lineTo(...path(i / 50));
    c.stroke();
    const count = Math.floor(length / 24);
    for (let i = 1; i < count; i++) {
      const [x,y] = path(i / count);
      const drop = i % 3 === 0 ? 13 : 6;
      c.strokeStyle = '#a0b2a1';
      c.beginPath();
      c.moveTo(x,y);
      c.lineTo(x,y + drop);
      c.stroke();
      this.lights.push({x,y:y + drop + 2,r:3.5, index:i, phase:i * .72});
    }
    const [x,y] = path(1);
    this.star(c,x,y,8);
  }

  tree(c, x, bottom, size) {
    const top = bottom - size;
    c.save();
    c.translate(x,top);
    c.scale(size/180,size/180);
    c.fillStyle = '#815645';
    c.fillRect(-7,151,14,24);
    for (let k = 3; k >= 0; k--) {
      const width = 25 + k * 14;
      const y = 12 + k * 31;
      c.beginPath();
      c.moveTo(0,y);
      c.lineTo(width,y + 56);
      c.quadraticCurveTo(width * .67,y + 61,width * .44,y + 53);
      c.quadraticCurveTo(width * .2,y + 67,0,y + 58);
      c.quadraticCurveTo(-width * .2,y + 67,-width * .44,y + 53);
      c.quadraticCurveTo(-width * .67,y + 61,-width,y + 56);
      c.closePath();
      c.fillStyle = ['#367e6c','#297260','#216453','#185447'][k];
      c.fill();
      c.strokeStyle = '#add5d3';
      c.lineWidth = 2;
      c.stroke();
      c.beginPath();
      c.moveTo(-width * .71,y + 43);
      c.quadraticCurveTo(0,y + 65,width * .71,y + 43);
      c.strokeStyle = '#e9c380';
      c.lineWidth = 1.1;
      c.stroke();
      for (let j = 0; j < k + 3; j++) {
        const t = j / (k + 2);
        const dx = (t * 2 - 1) * width * .71;
        const dy = y + 43 + 44 * t * (1 - t);
        this.lights.push({
          x:x + dx*size/180, y:top + dy*size/180, r:3.1*size/180,
          index:k+j, phase:j * 1.6 + k * .95 + (x > this.width / 2 ? Math.PI : 0)
        });
      }
      for (const sign of [-1,1]) {
        const dx = sign * width * .32;
        c.beginPath();
        c.arc(dx,y + 36,4.7,0,Math.PI*2);
        c.fillStyle = sign > 0 ? '#f5bc54' : '#f16676';
        c.fill();
        c.fillStyle = '#fff4db';
        c.fillRect(dx-2,y + 34,2,2);
      }
    }
    this.star(c,0,12,12);
    c.restore();
  }

  draw(now) {
    if (!this.scene || this.canvas.hidden || (this.motion.matches && this.last)) return;
    const elapsed = this.last ? Math.min((now - this.last) / 1000, .1) : 0;
    this.last = now || 1;
    const c = this.ctx;
    c.clearRect(0,0,this.width,this.height);
    c.drawImage(this.scene,0,0,this.width,this.height);
    const colors = ['#ffda80','#ff838e','#89e8da','#b1caff'];
    for (const light of this.lights) {
      const cycle = .5 + .5 * Math.cos(now / 430 - light.phase);
      const power = this.motion.matches ? 1 : Math.max(0, Math.min(1, (cycle - .18) / .54));
      const brightness = power * power * (3 - 2 * power);
      const color = colors[light.index % colors.length];
      c.globalAlpha = .22 + .78 * brightness;
      c.fillStyle = color;
      c.beginPath();
      c.arc(light.x,light.y,light.r * (.84 + .16 * brightness),0,Math.PI*2);
      c.fill();
      if (brightness > .5) {
        c.globalAlpha = (brightness - .5) * 1.7;
        c.fillStyle = '#fff9e9';
        c.beginPath();
        c.arc(light.x,light.y,light.r * .46,0,Math.PI*2);
        c.fill();
      }
    }
    c.fillStyle = '#f0f8ff';
    for (const flake of this.flakes) {
      flake.y = (flake.y + flake.speed * elapsed) % this.height;
      const x = flake.x + flake.drift * Math.sin(now/2200 + flake.phase);
      c.globalAlpha = x > this.width*.2 && x < this.width*.8 ? .24 : .68;
      c.beginPath();
      c.arc(x,flake.y,flake.radius,0,Math.PI*2);
      c.fill();
    }
    c.globalAlpha = 1;
  }
}
