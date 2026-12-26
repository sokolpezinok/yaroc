import { DnsEntry, MqttClient, MqttConfig, SignalInfo, SignalStrength } from '../index';

const SIGNAL_STICKS = ['▁▁▁▁', '▂▁▁▁', '▂▄▁▁', '▂▄▆▁', '▂▄▆█'] as const;

function signalStrength(signalInfo: SignalInfo): SignalStrength {
  if (signalInfo.kind === 'Cellular') {
    switch (signalInfo.info.kind) {
      case 'Disconnected':
        return SignalStrength.Disconnected;
      case 'ConnectedWithoutInfo':
        return SignalStrength.Weak;
      case 'Cell':
        return signalInfo.info.signalStrength;
    }
  }
  switch (signalInfo.info.kind) {
    case 'Disconnected':
      return SignalStrength.Disconnected;
    case 'OverWire':
      return SignalStrength.Excellent;
    case 'Lora':
      return signalInfo.info.signalStrength;
  }
}

function formatSignal(signalInfo: SignalInfo): string {
  return SIGNAL_STICKS[signalStrength(signalInfo)];
}

function parseArgs() {
  const args = process.argv.slice(2);
  let url = 'broker.emqx.io';
  const dns: string[] = [];
  let mshChannel: string | null = null;

  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--url' || args[i] === '-u') {
      url = args[++i];
    } else if (args[i] === '--dns' || args[i] === '-d') {
      dns.push(args[++i]);
    } else if (args[i] === '--msh-channel' || args[i] === '-m') {
      mshChannel = args[++i];
    }
  }

  return { url, dns, mshChannel };
}

async function main() {
  const { url, dns, mshChannel } = parseArgs();

  const parsedDns: DnsEntry[] = [];
  for (const entry of dns) {
    const parts = entry.split(',');
    if (parts.length === 2) {
      const [name, mac] = parts;
      parsedDns.push({ name, macAddress: mac });
    } else {
      console.error(`DNS record in the wrong format: ${entry}. It should be <name>,<MAC_address>`);
    }
  }

  const mqttConfig1: MqttConfig = {
    url,
    port: 1883,
    username: undefined,
    password: undefined,
    keepAliveSecs: 15,
    meshtasticChannel: mshChannel ?? undefined,
  };

  const mqttConfig2: MqttConfig = {
    url: 'broker.hivemq.com',
    port: 1883,
    username: undefined,
    password: undefined,
    keepAliveSecs: 15,
    meshtasticChannel: mshChannel ?? undefined,
  };
  console.log('Starting Yaroc Native TypeScript client...');
  const client = new MqttClient(parsedDns, [mqttConfig1, mqttConfig2]);

  client.start((err, event) => {
    if (err) {
      console.error('Yaroc client encountered an error:', err);
      return;
    }

    if ('status' in event) {
      console.log('Everything initialized, starting the event loop');
      return;
    }

    switch (event.type) {
      case 'CellularLog':
        console.log(`[CellularLog] ${event.payload.text}`);
        break;
      case 'SiPunches':
        for (const punchLog of event.payload) {
          console.log(`[SiPunch] ${punchLog.hostInfo.name} ${punchLog.punch.card} punched ${punchLog.punch.code} at ${punchLog.punch.time}, latency ${punchLog.latencyMs}ms`);
        }
        break;
      case 'SiPunch':
        console.log(`[SiPunch] ${event.payload.card} punched ${event.payload.code} at ${event.payload.time}`);
        break;
      case 'MeshtasticLog': {
        const meta =
          event.payload.channel !== undefined
            ? ` (Channel: ${event.payload.channel}, Gateway: ${event.payload.gatewayId})`
            : '';
        console.log(`[MeshtasticLog]${meta} ${event.payload.text}`);
        break;
      }
      case 'NodeInfos':
        console.log(
          '[NodeInfos]',
          event.payload.map((node) => ({
            ...node,
            signalSticks: formatSignal(node.signalInfo),
          })),
        );
        break;
    }
  });

  // Handle process shutdown gracefully
  process.on('SIGINT', () => {
    console.log('\nShutting down...');
    client.stop();
    process.exit(0);
  });
}

main().catch(console.error);
