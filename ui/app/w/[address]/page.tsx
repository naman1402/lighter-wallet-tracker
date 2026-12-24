import type { Metadata } from "next";
import { notFound, redirect } from "next/navigation";
import { WalletView } from "../../../components/wallet-view.tsx";
import { normalizeAddress } from "../../../lib/address.ts";
import { shortAddress } from "../../../lib/format.ts";

type Props = { params: Promise<{ address: string }> };

export async function generateMetadata({ params }: Props): Promise<Metadata> {
  const address = normalizeAddress((await params).address);
  return { title: address ? shortAddress(address) : "Not found" };
}

export default async function WalletPage({ params }: Props) {
  const requested = (await params).address;
  const address = normalizeAddress(requested);
  if (!address) notFound();
  // One spelling per wallet, so the page matches its row in the watchlist.
  if (address !== requested) redirect(`/w/${address}`);
  return <WalletView key={address} address={address} />;
}
