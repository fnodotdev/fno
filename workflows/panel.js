export const meta = {
  name: 'panel',
  description: 'Run one schema-checked agent per labelled prompt and return the labelled results',
  phases: [{ title: 'Panel', detail: 'one agent per labelled prompt' }],
}

phase('Panel')
const items = Array.isArray(args && args.items) ? args.items : []
const schema = args && args.schema
const outs = await parallel(items.map(item => () => {
  const opts = { label: item.label, phase: 'Panel', schema }
  if (args.model) opts.model = args.model
  return agent(item.prompt, opts)
}))
const results = []
const missing = []
items.forEach((item, i) => {
  if (outs[i] == null) missing.push(item.label)
  else results.push({ label: item.label, value: outs[i] })
})
if (missing.length) log(`panel: no result from ${missing.join(', ')}`)
return { results, missing }
