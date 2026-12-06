/** @type {import('tailwindcss').Config} */

// Swiss typographic system: one sans family, a strict type scale, square
// corners, and a single high-contrast accent. Colours stay HSL channels in CSS
// variables so light/dark swap without recompiling.
const hsl = (variable) => `hsl(var(${variable}) / <alpha-value>)`;

export default {
  darkMode: ["class"],
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        border: hsl("--border"),
        input: hsl("--input"),
        ring: hsl("--ring"),
        background: hsl("--background"),
        foreground: hsl("--foreground"),
        primary: { DEFAULT: hsl("--primary"), foreground: hsl("--primary-foreground") },
        secondary: { DEFAULT: hsl("--secondary"), foreground: hsl("--secondary-foreground") },
        destructive: { DEFAULT: hsl("--destructive"), foreground: hsl("--destructive-foreground") },
        muted: { DEFAULT: hsl("--muted"), foreground: hsl("--muted-foreground") },
        accent: { DEFAULT: hsl("--accent"), foreground: hsl("--accent-foreground") },
        popover: { DEFAULT: hsl("--popover"), foreground: hsl("--popover-foreground") },
        card: { DEFAULT: hsl("--card"), foreground: hsl("--card-foreground") },
        recall: { DEFAULT: hsl("--recall"), foreground: hsl("--recall-foreground") },
        success: { DEFAULT: hsl("--success"), foreground: "hsl(0 0% 100%)" },
        info: { DEFAULT: hsl("--info"), foreground: "hsl(0 0% 100%)" },
        warning: { DEFAULT: hsl("--warning"), foreground: "hsl(0 0% 100%)" },
      },
      borderRadius: {
        lg: "0px",
        md: "0px",
        sm: "0px",
        xl: "0px",
        "2xl": "0px",
        full: "999px",
      },
      fontFamily: {
        sans: [
          "Inter",
          '"Helvetica Neue"',
          "Helvetica",
          "Arial",
          '"Noto Sans SC"',
          '"Microsoft YaHei UI"',
          '"PingFang SC"',
          "system-ui",
          "sans-serif",
        ],
        mono: ['"Cascadia Mono"', '"JetBrains Mono"', "Consolas", '"SFMono-Regular"', "monospace"],
      },
      fontSize: {
        display: ["30px", { lineHeight: "34px", letterSpacing: "-0.035em", fontWeight: "700" }],
        heading: ["20px", { lineHeight: "26px", letterSpacing: "-0.025em", fontWeight: "700" }],
        subheading: ["15px", { lineHeight: "22px", letterSpacing: "-0.01em", fontWeight: "600" }],
        body: ["13px", { lineHeight: "21px" }],
        label: ["10px", { lineHeight: "14px", letterSpacing: "0.16em", fontWeight: "700" }],
      },
      keyframes: {
        "recall-in": {
          from: { opacity: "0", transform: "translateY(6px)" },
          to: { opacity: "1", transform: "translateY(0)" },
        },
        "toast-in": {
          from: { opacity: "0", transform: "translateY(8px)" },
          to: { opacity: "1", transform: "translateY(0)" },
        },
        "dot-blink": {
          "0%, 60%": { opacity: "1" },
          "61%, 100%": { opacity: "0.25" },
        },
      },
      animation: {
        "recall-in": "recall-in 180ms ease-out both",
        "toast-in": "toast-in 160ms ease-out both",
        "pulse-soft": "dot-blink 2.4s steps(1, end) infinite",
      },
    },
  },
  plugins: [require("tailwindcss-animate")],
};
