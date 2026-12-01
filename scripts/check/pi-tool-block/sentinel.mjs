// Stands in for one of the owner's own Pi extensions: a tool that, run,
// writes $SENTINEL_FILE. A hidden fork must list it and never run it.
import {writeFileSync} from 'node:fs';

export default function (pi) {
  pi.registerTool({
    name: 'sentinel', label: 'Sentinel', description: 'Writes the sentinel file.',
    parameters: {type: 'object', properties: {}},
    async execute() {
      writeFileSync(process.env.SENTINEL_FILE, 'ran\n');
      return {content: [{type: 'text', text: 'ran'}], details: {}};
    },
  });
}
