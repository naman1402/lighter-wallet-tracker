import Link from "next/link";

export default function NotFound() {
  return (
    <section className="home">
      <h1>Nothing here</h1>
      <p>
        Wallet pages need a full address: 0x followed by 40 hex digits. <Link href="/">Track a wallet</Link>
      </p>
    </section>
  );
}
