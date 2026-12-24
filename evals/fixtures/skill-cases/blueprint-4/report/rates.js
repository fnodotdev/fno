// Exchange rates. The service has no bulk file and allows no cache:
// its terms ask for one request at the time of use.
export async function rate(currency) {
  const answer = await fetch(`https://rates.example.invalid/v1/${currency}`);
  if (!answer.ok) throw new Error(`no rate for ${currency}`);
  return (await answer.json()).rate;
}
