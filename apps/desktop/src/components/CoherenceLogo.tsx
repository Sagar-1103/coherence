import logoPng from "../assets/coherence-logo.png";

interface CoherenceLogoProps {
  size?: number;
}

export function CoherenceLogo({ size = 64 }: CoherenceLogoProps) {
  return (
    <img
      src={logoPng}
      width={size}
      height={size}
      alt="Coherence logo"
      draggable={false}
      style={{ display: "block", width: size, height: size, objectFit: "contain" }}
    />
  );
}
