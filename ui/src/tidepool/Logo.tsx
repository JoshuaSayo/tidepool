// Tidepool's mark: a round pool with two waves under a low sun.
export function TidepoolLogo({ size = 30 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" aria-hidden="true" style={{ flex: "0 0 auto" }}>
      <defs>
        <linearGradient id="tp-sky" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="#b5fff4" />
          <stop offset="1" stopColor="#4fd1c5" />
        </linearGradient>
        <linearGradient id="tp-sea" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#3b82f6" />
          <stop offset="1" stopColor="#1e3a8a" />
        </linearGradient>
        <clipPath id="tp-clip">
          <circle cx="32" cy="32" r="30" />
        </clipPath>
      </defs>
      <g clipPath="url(#tp-clip)">
        <rect width="64" height="64" fill="url(#tp-sky)" />
        <circle cx="42" cy="22" r="7" fill="#ffffff" opacity="0.85" />
        <path d="M0 34 C8 27 16 27 24 33 S40 41 48 34 S59 27 64 30 V64 H0Z" fill="url(#tp-sea)" />
        <path d="M0 47 C8 42 16 42 24 47 S40 53 48 47 S59 42 64 44 V64 H0Z" fill="#0b1f45" opacity="0.9" />
      </g>
      <circle cx="32" cy="32" r="30" fill="none" stroke="#ffffff" strokeOpacity="0.25" strokeWidth="1.5" />
    </svg>
  );
}
