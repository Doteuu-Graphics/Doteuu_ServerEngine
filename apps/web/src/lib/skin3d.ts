// 라이브러리 없이 만든 작은 WebGL 플레이어 모델. 값이 바뀔 때만 한 번 그리고, 평소에는 아무 일도 하지 않는다.

import type { SkinModel } from './api';

type Box = {
  /** 텍스처 원점 */
  u: number;
  v: number;
  size: [number, number, number];
  /** 모델 좌표의 최소 모서리 (발바닥 y=0, 정면 +Z, 플레이어 오른쪽 -X) */
  at: [number, number, number];
  grow?: number;
  overlay?: boolean;
  mirror?: boolean;
};

export interface SkinRenderer {
  rotate(deltaYaw: number, deltaPitch: number): void;
  reset(): void;
  dispose(): void;
}

const FLOATS_PER_VERTEX = 9;
const UV_INSET = 0.01;
const HEAD_GROW = 0.5;
const LAYER_GROW = 0.25;
const START_YAW = -0.45;
const START_PITCH = 0.12;
const MAX_PITCH = 1.2;
const FOV = (28 * Math.PI) / 180;
const FIT_HEIGHT = 37;

const VERTEX = `
attribute vec3 a_pos;
attribute vec2 a_uv;
attribute vec3 a_normal;
attribute float a_overlay;
uniform mat4 u_view;
uniform mat4 u_turn;
varying vec2 v_uv;
varying float v_light;
varying float v_overlay;
void main() {
  vec3 normal = (u_turn * vec4(a_normal, 0.0)).xyz;
  v_light = 0.68 + 0.32 * max(dot(normal, normalize(vec3(-0.35, 0.6, 0.75))), 0.0);
  v_uv = a_uv;
  v_overlay = a_overlay;
  gl_Position = u_view * vec4(a_pos, 1.0);
}`;

const FRAGMENT = `
precision mediump float;
uniform sampler2D u_skin;
varying vec2 v_uv;
varying float v_light;
varying float v_overlay;
void main() {
  vec4 color = texture2D(u_skin, v_uv);
  if (v_overlay > 0.5 && color.a < 0.5) discard;
  gl_FragColor = vec4(color.rgb * v_light, 1.0);
}`;

/** 플레이어를 이루는 상자. 옛 64×32 스킨은 왼팔·왼다리를 오른쪽에서 뒤집어 쓰고 겉옷 층이 없다. */
export function playerBoxes(model: SkinModel, legacy: boolean, showHat: boolean): Box[] {
  const arm = model === 'slim' ? 3 : 4;
  const boxes: Box[] = [
    { u: 0, v: 0, size: [8, 8, 8], at: [-4, 24, -4] },
    { u: 16, v: 16, size: [8, 12, 4], at: [-4, 12, -2] },
    { u: 40, v: 16, size: [arm, 12, 4], at: [-4 - arm, 12, -2] },
    { u: 0, v: 16, size: [4, 12, 4], at: [-4, 0, -2] },
  ];
  if (showHat) boxes.push({ u: 32, v: 0, size: [8, 8, 8], at: [-4, 24, -4], grow: HEAD_GROW, overlay: true });
  if (legacy) {
    boxes.push(
      { u: 40, v: 16, size: [arm, 12, 4], at: [4, 12, -2], mirror: true },
      { u: 0, v: 16, size: [4, 12, 4], at: [0, 0, -2], mirror: true },
    );
    return boxes;
  }
  const layer = { grow: LAYER_GROW, overlay: true };
  boxes.push(
    { u: 32, v: 48, size: [arm, 12, 4], at: [4, 12, -2] },
    { u: 16, v: 48, size: [4, 12, 4], at: [0, 0, -2] },
    { u: 16, v: 32, size: [8, 12, 4], at: [-4, 12, -2], ...layer },
    { u: 40, v: 32, size: [arm, 12, 4], at: [-4 - arm, 12, -2], ...layer },
    { u: 48, v: 48, size: [arm, 12, 4], at: [4, 12, -2], ...layer },
    { u: 0, v: 32, size: [4, 12, 4], at: [-4, 0, -2], ...layer },
    { u: 0, v: 48, size: [4, 12, 4], at: [0, 0, -2], ...layer },
  );
  return boxes;
}

/** 상자 하나의 면 6개를 정점 배열로 만든다 (바깥에서 볼 때 시계 방향) */
export function boxVertices(box: Box, texWidth: number, texHeight: number): number[] {
  const [w, h, d] = box.size;
  const grow = box.grow ?? 0;
  const [x0, y0, z0] = [box.at[0] - grow, box.at[1] - grow, box.at[2] - grow];
  const [x1, y1, z1] = [box.at[0] + w + grow, box.at[1] + h + grow, box.at[2] + d + grow];
  const { u, v } = box;
  const rects = {
    top: [u + d, v, w, d],
    bottom: [u + d + w, v, w, d],
    right: [u, v + d, d, h],
    front: [u + d, v + d, w, h],
    left: [u + d + w, v + d, d, h],
    back: [u + d + w + d, v + d, w, h],
  };
  type Corner = [number, number, number];
  const faces: { rect: number[]; normal: Corner; corners: [Corner, Corner, Corner, Corner] }[] = [
    { rect: rects.front, normal: [0, 0, 1], corners: [[x0, y1, z1], [x1, y1, z1], [x1, y0, z1], [x0, y0, z1]] },
    { rect: rects.back, normal: [0, 0, -1], corners: [[x1, y1, z0], [x0, y1, z0], [x0, y0, z0], [x1, y0, z0]] },
    {
      rect: box.mirror ? rects.left : rects.right,
      normal: [-1, 0, 0],
      corners: [[x0, y1, z0], [x0, y1, z1], [x0, y0, z1], [x0, y0, z0]],
    },
    {
      rect: box.mirror ? rects.right : rects.left,
      normal: [1, 0, 0],
      corners: [[x1, y1, z1], [x1, y1, z0], [x1, y0, z0], [x1, y0, z1]],
    },
    { rect: rects.top, normal: [0, 1, 0], corners: [[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]] },
    { rect: rects.bottom, normal: [0, -1, 0], corners: [[x0, y0, z1], [x1, y0, z1], [x1, y0, z0], [x0, y0, z0]] },
  ];
  const out: number[] = [];
  for (const face of faces) {
    const [fu, fv, fw, fh] = face.rect;
    let left = (fu + UV_INSET) / texWidth;
    let right = (fu + fw - UV_INSET) / texWidth;
    if (box.mirror) [left, right] = [right, left];
    const top = (fv + UV_INSET) / texHeight;
    const bottom = (fv + fh - UV_INSET) / texHeight;
    const uvs = [[left, top], [right, top], [right, bottom], [left, bottom]];
    face.corners.forEach((corner, i) => {
      out.push(...corner, uvs[i][0], uvs[i][1], ...face.normal, box.overlay ? 1 : 0);
    });
  }
  return out;
}

function multiply(a: Float32Array, b: Float32Array): Float32Array {
  const out = new Float32Array(16);
  for (let c = 0; c < 4; c++) {
    for (let r = 0; r < 4; r++) {
      let sum = 0;
      for (let k = 0; k < 4; k++) sum += a[k * 4 + r] * b[c * 4 + k];
      out[c * 4 + r] = sum;
    }
  }
  return out;
}

function perspective(fov: number, aspect: number, near: number, far: number): Float32Array {
  const f = 1 / Math.tan(fov / 2);
  return new Float32Array([f / aspect, 0, 0, 0, 0, f, 0, 0, 0, 0, (far + near) / (near - far), -1, 0, 0, (2 * far * near) / (near - far), 0]);
}

function translate(x: number, y: number, z: number): Float32Array {
  return new Float32Array([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1]);
}

function rotateX(a: number): Float32Array {
  const [c, s] = [Math.cos(a), Math.sin(a)];
  return new Float32Array([1, 0, 0, 0, 0, c, s, 0, 0, -s, c, 0, 0, 0, 0, 1]);
}

function rotateY(a: number): Float32Array {
  const [c, s] = [Math.cos(a), Math.sin(a)];
  return new Float32Array([c, 0, -s, 0, 0, 1, 0, 0, s, 0, c, 0, 0, 0, 0, 1]);
}

function compile(gl: WebGLRenderingContext, type: number, source: string): WebGLShader | null {
  const shader = gl.createShader(type);
  if (!shader) return null;
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  return gl.getShaderParameter(shader, gl.COMPILE_STATUS) ? shader : null;
}

/** WebGL을 쓸 수 없으면 `null` */
export function createSkinRenderer(
  canvas: HTMLCanvasElement,
  skin: ImageBitmap,
  model: SkinModel,
  showHat: boolean,
  onLost: () => void,
): SkinRenderer | null {
  const gl = canvas.getContext('webgl', { alpha: true, antialias: true, powerPreference: 'low-power' });
  if (!gl) return null;
  const vs = compile(gl, gl.VERTEX_SHADER, VERTEX);
  const fs = compile(gl, gl.FRAGMENT_SHADER, FRAGMENT);
  const program = gl.createProgram();
  if (!vs || !fs || !program) return null;
  gl.attachShader(program, vs);
  gl.attachShader(program, fs);
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
  gl.useProgram(program);

  const vertices: number[] = [];
  const indices: number[] = [];
  for (const box of playerBoxes(model, skin.height === 32, showHat)) {
    const start = vertices.length / FLOATS_PER_VERTEX;
    vertices.push(...boxVertices(box, skin.width, skin.height));
    for (let face = 0; face < 6; face++) {
      const q = start + face * 4;
      indices.push(q, q + 1, q + 2, q, q + 2, q + 3);
    }
  }
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(vertices), gl.STATIC_DRAW);
  gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array(indices), gl.STATIC_DRAW);
  const stride = FLOATS_PER_VERTEX * 4;
  for (const [name, size, offset] of [['a_pos', 3, 0], ['a_uv', 2, 12], ['a_normal', 3, 20], ['a_overlay', 1, 32]] as const) {
    const location = gl.getAttribLocation(program, name);
    gl.enableVertexAttribArray(location);
    gl.vertexAttribPointer(location, size, gl.FLOAT, false, stride, offset);
  }

  gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
  gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
  gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, skin);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);

  gl.enable(gl.DEPTH_TEST);
  gl.enable(gl.CULL_FACE);
  gl.frontFace(gl.CW);
  gl.clearColor(0, 0, 0, 0);

  const uView = gl.getUniformLocation(program, 'u_view');
  const uTurn = gl.getUniformLocation(program, 'u_turn');
  const distance = FIT_HEIGHT / 2 / Math.tan(FOV / 2);
  const projection = perspective(FOV, canvas.width / canvas.height, 10, distance + 40);
  gl.viewport(0, 0, canvas.width, canvas.height);

  let yaw = START_YAW;
  let pitch = START_PITCH;
  let frame = 0;
  let alive = true;

  const draw = () => {
    frame = 0;
    if (!alive) return;
    const turn = multiply(rotateX(pitch), rotateY(yaw));
    const view = multiply(multiply(projection, translate(0, 0, -distance)), multiply(turn, translate(0, -16, 0)));
    gl.uniformMatrix4fv(uView, false, view);
    gl.uniformMatrix4fv(uTurn, false, turn);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.drawElements(gl.TRIANGLES, indices.length, gl.UNSIGNED_SHORT, 0);
  };
  const schedule = () => {
    if (!frame) frame = requestAnimationFrame(draw);
  };
  const lost = (event: Event) => {
    event.preventDefault();
    alive = false;
    onLost();
  };
  canvas.addEventListener('webglcontextlost', lost);
  draw();

  return {
    rotate(deltaYaw, deltaPitch) {
      yaw += deltaYaw;
      pitch = Math.min(MAX_PITCH, Math.max(-MAX_PITCH, pitch + deltaPitch));
      schedule();
    },
    reset() {
      yaw = START_YAW;
      pitch = START_PITCH;
      schedule();
    },
    dispose() {
      alive = false;
      if (frame) cancelAnimationFrame(frame);
      canvas.removeEventListener('webglcontextlost', lost);
      gl.getExtension('WEBGL_lose_context')?.loseContext();
    },
  };
}
