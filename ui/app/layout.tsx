import type { Metadata, Viewport } from "next";
import "@fontsource-variable/spline-sans/index.css";
import "@fontsource-variable/spline-sans-mono/index.css";
import "./globals.css";
import { Sidebar } from "../components/sidebar.tsx";
import { WatchlistProvider } from "../hooks/use-watchlist.tsx";

export const metadata: Metadata = {
  title: { default: "Lighter wallet tracker", template: "%s · Lighter wallet tracker" },
  description: "Live positions, fills, funding and PnL of public Lighter wallets.",
};

export const viewport: Viewport = { themeColor: "#0b0c0f", colorScheme: "dark" };

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en">
      <body>
        <WatchlistProvider>
          <Sidebar />
          <main>{children}</main>
        </WatchlistProvider>
      </body>
    </html>
  );
}
