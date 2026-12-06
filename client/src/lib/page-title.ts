/**
 * Set the browser title for a routed page: NO-SDR — Callsign — Page.
 * Keeps the social meta titles in step with the same value.
 */
export function setPageTitle(page: string, callsign?: string | null): void {
  const station = (callsign ?? '').trim();
  const parts = ['NO-SDR'];
  if (station && station.toUpperCase() !== 'NO-SDR') parts.push(station);
  if (page) parts.push(page);
  const title = parts.join(' — ');
  document.title = title;
  document
    .querySelector('meta[property="og:title"]')
    ?.setAttribute('content', title);
  document
    .querySelector('meta[name="twitter:title"]')
    ?.setAttribute('content', title);
}
