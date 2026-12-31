import { CoherenceLogo } from "./CoherenceLogo";
import { BoltIcon, LockIcon, PhoneIcon } from "./Icons";

export interface DiscoveredDevice {
  id: string;
  device_name: string;
  ip: string;
  port: number;
  active_lens: string | null;
  battery_percent: number | null;
  charging: boolean | null;
  streaming: boolean;
  connected: boolean;
  auth_required?: boolean;
  rtt_ms: number;
}

interface WifiRadarProps {
  devices: DiscoveredDevice[];
  scanning: boolean;
  sweepActive: boolean;
  connectingAddress: string | null;
  onSweepCycleEnd: () => void;
  onSelectDevice: (device: DiscoveredDevice) => void;
}

const RADAR_SLOTS: ReadonlyArray<{ angleDeg: number; radiusPct: number }> = [
  { angleDeg: -44, radiusPct: 33 },
  { angleDeg: 34, radiusPct: 35 },
  { angleDeg: 146, radiusPct: 33 },
  { angleDeg: -136, radiusPct: 35 },
  { angleDeg: 0, radiusPct: 40 },
  { angleDeg: 180, radiusPct: 40 },
  { angleDeg: -88, radiusPct: 39 },
  { angleDeg: 90, radiusPct: 39 },
];

export function WifiRadar({
  devices,
  scanning,
  sweepActive,
  connectingAddress,
  onSweepCycleEnd,
  onSelectDevice,
}: WifiRadarProps) {
  return (
    <div className="radar-stage-wrap">
      <div className="radar-header-line">
        <span className="radar-heading">
          {scanning || sweepActive
            ? "Scanning Wi-Fi"
            : devices.length > 0
              ? `${devices.length} ${devices.length === 1 ? "device" : "devices"} nearby`
              : "Wi-Fi discovery"}
        </span>
      </div>

      <div className="radar-dish" role="region" aria-label="Wi-Fi device radar">
        <div className="radar-ring radar-ring-outer" aria-hidden="true" />
        <div className="radar-ring radar-ring-mid" aria-hidden="true" />
        <div className="radar-ring radar-ring-inner" aria-hidden="true" />
        <div className="radar-axis-x" aria-hidden="true" />
        <div className="radar-axis-y" aria-hidden="true" />
        <div
          className={`radar-sweep ${sweepActive ? "radar-sweep-active" : ""}`}
          onAnimationIteration={onSweepCycleEnd}
          aria-hidden="true"
        />

        <div
          className={`radar-hub ${sweepActive ? "radar-hub-scanning" : ""}`}
          aria-hidden="true"
        >
          <CoherenceLogo size={24} />
        </div>

        {devices.slice(0, RADAR_SLOTS.length).map((device, index) => {
          const slot = RADAR_SLOTS[index];
          const rad = (slot.angleDeg * Math.PI) / 180;
          const x = 50 + Math.cos(rad) * slot.radiusPct;
          const y = 50 + Math.sin(rad) * slot.radiusPct;
          const address = `${device.ip}:${device.port}`;
          const isThisConnecting = connectingAddress === address;
          const isAnyConnecting = connectingAddress !== null;

          return (
            <button
              key={device.id}
              type="button"
              className={`radar-node ${isThisConnecting ? "radar-node-connecting" : ""}`}
              style={{ left: `${x}%`, top: `${y}%` }}
              disabled={isAnyConnecting}
              onClick={() => onSelectDevice(device)}
              aria-label={`Connect to ${device.device_name} at ${address}${
                device.auth_required ? " (PIN required)" : ""
              }`}
            >
              <span className="radar-node-avatar">
                <PhoneIcon size={18} />
                <span
                  className={`radar-node-badge ${
                    isThisConnecting
                      ? "dot-warn dot-pulse"
                      : device.connected
                        ? "dot-warn"
                        : "dot-live"
                  }`}
                />
              </span>
              <span className="radar-node-meta">
                <span className="radar-node-name-row">
                  <span className="radar-node-name">{device.device_name}</span>
                  {device.auth_required && (
                    <LockIcon size={11} className="radar-node-lock" />
                  )}
                </span>
                <span className="radar-node-sub">
                  {isThisConnecting ? (
                    "Connecting…"
                  ) : (
                    <>
                      <span>{device.ip}</span>
                      <span>·</span>
                      <span>{device.rtt_ms} ms</span>
                      {device.battery_percent !== null && (
                        <>
                          <span>·</span>
                          <span className="hud-battery">
                            {device.battery_percent}%
                            {device.charging ? <BoltIcon size={10} /> : null}
                          </span>
                        </>
                      )}
                    </>
                  )}
                </span>
              </span>
            </button>
          );
        })}
      </div>

      <div className="radar-footer-line">
        <p className="radar-caption">
          {devices.length > 0
            ? "Select a phone to connect"
            : scanning || sweepActive
              ? "Listening for Coherence Mobile on your network…"
              : "No phones found · Click scan below or enter IP"}
        </p>
      </div>
    </div>
  );
}
