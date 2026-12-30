import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";

interface VideoPreviewProps {
  active: boolean;
  className?: string;
}

const VERT_SRC = `
attribute vec2 aPos;
attribute vec2 aTex;
varying vec2 vTex;
void main() {
  gl_Position = vec4(aPos, 0.0, 1.0);
  vTex = aTex;
}
`;

const FRAG_SRC = `
precision mediump float;
varying vec2 vTex;
uniform sampler2D texY;
uniform sampler2D texU;
uniform sampler2D texV;
void main() {
  float y = (texture2D(texY, vTex).r - 0.0625) * 1.1643;
  float u = texture2D(texU, vTex).r - 0.5;
  float v = texture2D(texV, vTex).r - 0.5;
  float r = y + 1.5958 * v;
  float g = y - 0.39173 * u - 0.81290 * v;
  float b = y + 2.017 * u;
  gl_FragColor = vec4(clamp(vec3(r, g, b), 0.0, 1.0), 1.0);
}
`;

interface GlContextState {
  gl: WebGLRenderingContext;
  texY: WebGLTexture;
  texU: WebGLTexture;
  texV: WebGLTexture;
  width: number;
  height: number;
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

  const quad = new Float32Array([
    -1, -1, 0, 1,
     1, -1, 1, 1,
    -1,  1, 0, 0,
     1,  1, 1, 0,
  ]);
  const vbo = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
  gl.bufferData(gl.ARRAY_BUFFER, quad, gl.STATIC_DRAW);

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

  gl.uniform1i(gl.getUniformLocation(prog, "texY"), 0);
  gl.uniform1i(gl.getUniformLocation(prog, "texU"), 1);
  gl.uniform1i(gl.getUniformLocation(prog, "texV"), 2);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

  return { gl, texY, texU, texV, width: 0, height: 0 };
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

export function VideoPreview({ active, className }: VideoPreviewProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    if (!active) return;

    const canvas = canvasRef.current;
    if (!canvas) return;
    const glState = initWebGl(canvas);
    if (!glState) return;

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
            if (cancelled || !(buf instanceof ArrayBuffer) || buf.byteLength < 16) {
              return;
            }
            const view = new DataView(buf);
            const width = view.getUint32(0, true);
            const height = view.getUint32(4, true);
            const seqLo = view.getUint32(8, true);
            const seqHi = view.getUint32(12, true);
            const seq = seqLo + seqHi * 0x100000000;

            const yLen = width * height;
            const cw = width >> 1;
            const ch = height >> 1;
            const uvLen = cw * ch;
            if (width === 0 || height === 0 || buf.byteLength < 16 + yLen + 2 * uvLen) {
              return;
            }

            lastSeq = seq;
            const yPlane = new Uint8Array(buf, 16, yLen);
            const uPlane = new Uint8Array(buf, 16 + yLen, uvLen);
            const vPlane = new Uint8Array(buf, 16 + yLen + uvLen, uvLen);

            const { gl, texY, texU, texV } = glState;
            const sameSize = glState.width === width && glState.height === height;
            if (!sameSize) {
              canvas.width = width;
              canvas.height = height;
              gl.viewport(0, 0, width, height);
            }

            uploadPlane(gl, 0, texY, width, height, yPlane, sameSize);
            uploadPlane(gl, 1, texU, cw, ch, uPlane, sameSize);
            uploadPlane(gl, 2, texV, cw, ch, vPlane, sameSize);
            glState.width = width;
            glState.height = height;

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
    };
  }, [active]);

  return <canvas ref={canvasRef} className={className} />;
}
