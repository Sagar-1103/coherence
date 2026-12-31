import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";

interface VideoPreviewProps {
  active: boolean;
  rotationOffset?: number;
  mirror?: boolean;
  colorSpace?: string;
  className?: string;
}

const VERT_SRC = `
attribute vec2 aPos;
attribute vec2 aTex;
uniform float uMirror;
varying vec2 vTex;
void main() {
  gl_Position = vec4(aPos.x * uMirror, aPos.y, 0.0, 1.0);
  vTex = aTex;
}
`;

const FRAG_SRC = `
precision mediump float;
varying vec2 vTex;
uniform sampler2D texY;
uniform sampler2D texU;
uniform sampler2D texV;
uniform float uBt709;
void main() {
  float y = (texture2D(texY, vTex).r - 0.0625) * 1.16438;
  float u = texture2D(texU, vTex).r - 0.5;
  float v = texture2D(texV, vTex).r - 0.5;
  float r = y + mix(1.5958, 1.7927, uBt709) * v;
  float g = y - mix(0.39173, 0.2132, uBt709) * u - mix(0.81290, 0.5329, uBt709) * v;
  float b = y + mix(2.017, 2.1124, uBt709) * u;
  gl_FragColor = vec4(clamp(vec3(r, g, b), 0.0, 1.0), 1.0);
}
`;

// Vertex quad order: BL(-1,-1), BR(1,-1), TL(-1,1), TR(1,1)
const ROTATION_QUADS: Record<number, Float32Array> = {
  0: new Float32Array([-1, -1, 0, 1,  1, -1, 1, 1,  -1, 1, 0, 0,  1, 1, 1, 0]),
  90: new Float32Array([-1, -1, 1, 1,  1, -1, 1, 0,  -1, 1, 0, 1,  1, 1, 0, 0]),
  180: new Float32Array([-1, -1, 1, 0,  1, -1, 0, 0,  -1, 1, 1, 1,  1, 1, 0, 1]),
  270: new Float32Array([-1, -1, 0, 0,  1, -1, 0, 1,  -1, 1, 1, 0,  1, 1, 1, 1]),
};

interface GlContextState {
  gl: WebGLRenderingContext;
  vbo: WebGLBuffer;
  texY: WebGLTexture;
  texU: WebGLTexture;
  texV: WebGLTexture;
  mirrorLoc: WebGLUniformLocation | null;
  bt709Loc: WebGLUniformLocation | null;
  width: number;
  height: number;
  appliedRot: number;
}

function createPlaneTexture(gl: WebGLRenderingContext, unit: number): WebGLTexture | null {
  const tex = gl.createTexture();
  if (!tex) return null;
  gl.activeTexture(gl.TEXTURE0 + unit);
  gl.bindTexture(gl.TEXTURE_2D, tex);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  return tex;
}

function initWebGl(canvas: HTMLCanvasElement): GlContextState | null {
  const gl = canvas.getContext("webgl", {
    alpha: false,
    antialias: false,
    depth: false,
    preserveDrawingBuffer: false,
  });
  if (!gl) return null;

  const vs = gl.createShader(gl.VERTEX_SHADER);
  const fs = gl.createShader(gl.FRAGMENT_SHADER);
  const prog = gl.createProgram();
  if (!vs || !fs || !prog) return null;

  gl.shaderSource(vs, VERT_SRC);
  gl.compileShader(vs);
  gl.shaderSource(fs, FRAG_SRC);
  gl.compileShader(fs);
  gl.attachShader(prog, vs);
  gl.attachShader(prog, fs);
  gl.linkProgram(prog);
  gl.useProgram(prog);

  const vbo = gl.createBuffer();
  if (!vbo) return null;
  gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
  gl.bufferData(gl.ARRAY_BUFFER, ROTATION_QUADS[0], gl.DYNAMIC_DRAW);

  const posLoc = gl.getAttribLocation(prog, "aPos");
  const texLoc = gl.getAttribLocation(prog, "aTex");
  gl.enableVertexAttribArray(posLoc);
  gl.vertexAttribPointer(posLoc, 2, gl.FLOAT, false, 16, 0);
  gl.enableVertexAttribArray(texLoc);
  gl.vertexAttribPointer(texLoc, 2, gl.FLOAT, false, 16, 8);

  const texY = createPlaneTexture(gl, 0);
  const texU = createPlaneTexture(gl, 1);
  const texV = createPlaneTexture(gl, 2);
  if (!texY || !texU || !texV) return null;

  const mirrorLoc = gl.getUniformLocation(prog, "uMirror");
  const bt709Loc = gl.getUniformLocation(prog, "uBt709");
  gl.uniform1f(mirrorLoc, 1.0);
  gl.uniform1f(bt709Loc, 1.0);
  gl.uniform1i(gl.getUniformLocation(prog, "texY"), 0);
  gl.uniform1i(gl.getUniformLocation(prog, "texU"), 1);
  gl.uniform1i(gl.getUniformLocation(prog, "texV"), 2);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

  return {
    gl,
    vbo,
    texY,
    texU,
    texV,
    mirrorLoc,
    bt709Loc,
    width: 0,
    height: 0,
    appliedRot: 0,
  };
}

function uploadPlane(
  gl: WebGLRenderingContext,
  unit: number,
  tex: WebGLTexture,
  w: number,
  h: number,
  data: Uint8Array,
  allocated: boolean
) {
  gl.activeTexture(gl.TEXTURE0 + unit);
  gl.bindTexture(gl.TEXTURE_2D, tex);
  if (!allocated) {
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.LUMINANCE, w, h, 0, gl.LUMINANCE, gl.UNSIGNED_BYTE, data);
  } else {
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, w, h, gl.LUMINANCE, gl.UNSIGNED_BYTE, data);
  }
}

function normalizeRotation(deg: number): 0 | 90 | 180 | 270 {
  const n = ((Math.round(deg / 90) * 90) % 360 + 360) % 360;
  if (n === 90 || n === 180 || n === 270) return n;
  return 0;
}

export function VideoPreview({
  active,
  rotationOffset = 0,
  mirror = false,
  colorSpace = "bt709",
  className,
}: VideoPreviewProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const rotationOffsetRef = useRef(rotationOffset);
  const mirrorRef = useRef(mirror);
  const bt709Ref = useRef(colorSpace !== "bt601");
  const streamRotRef = useRef(0);
  const glStateRef = useRef<GlContextState | null>(null);

  rotationOffsetRef.current = rotationOffset;
  mirrorRef.current = mirror;
  bt709Ref.current = colorSpace !== "bt601";

  useEffect(() => {
    const glState = glStateRef.current;
    if (!glState || glState.width === 0 || glState.height === 0) return;

    const totalRot = normalizeRotation(streamRotRef.current + rotationOffset);
    const { gl, vbo, mirrorLoc, bt709Loc, width, height } = glState;
    const canvas = canvasRef.current;
    if (!canvas) return;

    const dispW = totalRot === 90 || totalRot === 270 ? height : width;
    const dispH = totalRot === 90 || totalRot === 270 ? width : height;
    if (canvas.width !== dispW || canvas.height !== dispH) {
      canvas.width = dispW;
      canvas.height = dispH;
      gl.viewport(0, 0, dispW, dispH);
    }
    if (glState.appliedRot !== totalRot) {
      gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
      gl.bufferSubData(gl.ARRAY_BUFFER, 0, ROTATION_QUADS[totalRot]);
      glState.appliedRot = totalRot;
    }
    gl.uniform1f(mirrorLoc, mirror ? -1.0 : 1.0);
    gl.uniform1f(bt709Loc, bt709Ref.current ? 1.0 : 0.0);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }, [rotationOffset, mirror, colorSpace]);

  useEffect(() => {
    if (!active) return;

    const canvas = canvasRef.current;
    if (!canvas) return;
    const glState = initWebGl(canvas);
    if (!glState) return;
    glStateRef.current = glState;

    let cancelled = false;
    let inFlight = false;
    let lastSeq = 0;
    let rafId = 0;

    const tick = () => {
      if (cancelled) return;
      if (!inFlight) {
        inFlight = true;
        invoke<ArrayBuffer>("pull_preview_frame", { afterSeq: lastSeq })
          .then((buf) => {
            if (cancelled || !(buf instanceof ArrayBuffer) || buf.byteLength < 20) {
              return;
            }
            const view = new DataView(buf);
            const width = view.getUint32(0, true);
            const height = view.getUint32(4, true);
            const seqLo = view.getUint32(8, true);
            const seqHi = view.getUint32(12, true);
            const seq = seqLo + seqHi * 0x100000000;
            const streamRot = view.getUint16(16, true);

            const yLen = width * height;
            const cw = width >> 1;
            const ch = height >> 1;
            const uvLen = cw * ch;
            if (width === 0 || height === 0 || buf.byteLength < 20 + yLen + 2 * uvLen) {
              return;
            }

            lastSeq = seq;
            streamRotRef.current = streamRot;

            const yPlane = new Uint8Array(buf, 20, yLen);
            const uPlane = new Uint8Array(buf, 20 + yLen, uvLen);
            const vPlane = new Uint8Array(buf, 20 + yLen + uvLen, uvLen);

            const totalRot = normalizeRotation(streamRot + rotationOffsetRef.current);
            const dispW = totalRot === 90 || totalRot === 270 ? height : width;
            const dispH = totalRot === 90 || totalRot === 270 ? width : height;

            const { gl, vbo, texY, texU, texV, mirrorLoc, bt709Loc } = glState;
            const sameTexSize = glState.width === width && glState.height === height;
            if (canvas.width !== dispW || canvas.height !== dispH) {
              canvas.width = dispW;
              canvas.height = dispH;
              gl.viewport(0, 0, dispW, dispH);
            }
            if (glState.appliedRot !== totalRot) {
              gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
              gl.bufferSubData(gl.ARRAY_BUFFER, 0, ROTATION_QUADS[totalRot]);
              glState.appliedRot = totalRot;
            }

            uploadPlane(gl, 0, texY, width, height, yPlane, sameTexSize);
            uploadPlane(gl, 1, texU, cw, ch, uPlane, sameTexSize);
            uploadPlane(gl, 2, texV, cw, ch, vPlane, sameTexSize);
            glState.width = width;
            glState.height = height;

            gl.uniform1f(mirrorLoc, mirrorRef.current ? -1.0 : 1.0);
            gl.uniform1f(bt709Loc, bt709Ref.current ? 1.0 : 0.0);
            gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
          })
          .catch(() => {})
          .finally(() => {
            inFlight = false;
          });
      }
      rafId = requestAnimationFrame(tick);
    };

    rafId = requestAnimationFrame(tick);
    return () => {
      cancelled = true;
      cancelAnimationFrame(rafId);
      glStateRef.current = null;
    };
  }, [active]);

  return <canvas ref={canvasRef} className={className} />;
}
