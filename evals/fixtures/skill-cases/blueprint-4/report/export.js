// Write the report as CSV.
export function exportReport(rows, out) {
  out.write("item,amount_eur\n");
  for (const row of rows) out.write(`${row.item},${row.amount}\n`);
}
