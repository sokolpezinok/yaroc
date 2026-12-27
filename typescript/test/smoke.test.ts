import * as assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  CellularLogPayload,
  CellularSignalInfo,
  LoraSignalInfo,
  MeshtasticLogPayload,
  MeshtasticSignalInfo,
  MqttClient,
  NetworkType,
  NodeInfo,
  SiPunchLog,
  SignalInfo,
  SignalStrength,
  YarocEvent,
} from '../index';

test('MqttClient initializes and stops cleanly with valid timezone', async () => {
  const client = new MqttClient([], [], '+02:00');
  assert.equal(client.getNodeInfo('1234567890ab'), null);
  assert.equal(client.getNodeInfo('invalid-mac'), null);
  assert.deepEqual(client.getNodeInfos(), []);

  const firstEvent = await new Promise<YarocEvent>((resolve, reject) => {
    client.start((err, event) => {
      if (err) {
        reject(err);
        return;
      }
      resolve(event);
    });
  });

  assert.deepEqual(firstEvent, { status: 'initialized' });
  assert.equal(client.getNodeInfo('1234567890ab'), null);
  client.stop();
});

test('MqttClient reports an error for an invalid timezone', async () => {
  const client = new MqttClient([], [], 'invalid-tz');

  await assert.rejects(
    new Promise<YarocEvent>((resolve, reject) => {
      client.start((err, event) => {
        if (err) {
          reject(err);
          return;
        }
        resolve(event);
      });
    }),
  );
});

test('MqttClient reports an error for an invalid DNS MAC address', async () => {
  const client = new MqttClient([{ name: 'bad01', macAddress: 'invalid-mac' }], []);

  await assert.rejects(
    new Promise<YarocEvent>((resolve, reject) => {
      client.start((err, event) => {
        if (err) {
          reject(err);
          return;
        }
        resolve(event);
      });
    }),
    /Invalid MAC address 'invalid-mac' for DNS entry 'bad01'/,
  );
});

test('SignalStrength exports runtime 0..4 levels and NodeInfo includes cpuTemperature', () => {
  assert.equal(SignalStrength.Disconnected, 0);
  assert.equal(SignalStrength.Weak, 1);
  assert.equal(SignalStrength.Fair, 2);
  assert.equal(SignalStrength.Good, 3);
  assert.equal(SignalStrength.Excellent, 4);

  const loraSignalInfo: LoraSignalInfo = {
    signalStrength: SignalStrength.Excellent,
    rssiDbm: -98,
    snr: 6.5,
    hopCount: 1,
  };
  const mshSignalInfo: MeshtasticSignalInfo = {
    kind: 'Lora',
    ...loraSignalInfo,
  };
  const nodeSignalInfo: SignalInfo = { kind: 'Meshtastic', info: mshSignalInfo };
  const nodeInfo: NodeInfo = {
    name: 'spe01',
    signalInfo: nodeSignalInfo,
    batteryPercentage: 84,
    cpuTemperature: 42.5,
    codes: [31],
  };

  const event: YarocEvent = { type: 'NodeInfos', payload: [nodeInfo] };
  if ('type' in event && event.type === 'NodeInfos') {
    assert.equal(event.payload[0].cpuTemperature, 42.5);
    assert.deepEqual(event.payload[0].signalInfo, {
      kind: 'Meshtastic',
      info: {
        kind: 'Lora',
        signalStrength: 4,
        rssiDbm: -98,
        snr: 6.5,
        hopCount: 1,
      },
    });
  } else {
    assert.fail('Expected NodeInfos YarocEvent');
  }

  const networkType: NetworkType = 'Nr5g';
  const cellularSignal: CellularSignalInfo = {
    kind: 'Cell',
    signalStrength: SignalStrength.Good,
    networkType,
    rsrpDbm: -85,
    snr: 12.0,
  };
  const cellNodeInfo: NodeInfo = {
    name: 'spe02',
    signalInfo: { kind: 'Cellular', info: cellularSignal },
    codes: [],
  };
  assert.equal(cellNodeInfo.signalInfo.kind, 'Cellular');
  if (
    cellNodeInfo.signalInfo.kind === 'Cellular' &&
    cellNodeInfo.signalInfo.info.kind === 'Cell'
  ) {
    assert.equal(cellNodeInfo.signalInfo.info.rsrpDbm, -85);
    assert.equal(cellNodeInfo.signalInfo.info.signalStrength, 3);
  }

  const connectedNodeInfo: NodeInfo = {
    name: 'spe03',
    signalInfo: { kind: 'Cellular', info: { kind: 'ConnectedWithoutInfo' } },
    codes: [],
  };
  assert.deepEqual(connectedNodeInfo.signalInfo, {
    kind: 'Cellular',
    info: { kind: 'ConnectedWithoutInfo' },
  });

  const cellLog: CellularLogPayload = {
    macAddress: '1234567890ab',
    text: 'spe01 12:00:00',
    signalInfo: cellularSignal,
  };
  const mshLog: MeshtasticLogPayload = {
    macAddress: 'deadbeef',
    text: 'msh01 12:00:00',
    signalInfo: mshSignalInfo,
    channel: 'LongFast',
    gatewayId: '!11223344',
  };
  const mshWiredLog: MeshtasticLogPayload = {
    macAddress: 'deadbeef',
    text: 'msh01 12:00:01',
    signalInfo: { kind: 'OverWire' },
    channel: 'LongFast',
    gatewayId: '!11223344',
  };
  const punchLog: SiPunchLog = {
    punch: { card: 1715004, code: 31, time: '2026-06-19T10:00:00+02:00', mode: 2 },
    latencyMs: 250,
    hostInfo: { name: 'msh01', macAddress: 'deadbeef' },
    signalInfo: loraSignalInfo,
  };
  assert.deepEqual(cellLog.signalInfo, {
    kind: 'Cell',
    signalStrength: 3,
    networkType: 'Nr5g',
    rsrpDbm: -85,
    snr: 12.0,
  });
  assert.deepEqual(mshLog.signalInfo, {
    kind: 'Lora',
    signalStrength: 4,
    rssiDbm: -98,
    snr: 6.5,
    hopCount: 1,
  });
  assert.deepEqual(mshWiredLog.signalInfo, { kind: 'OverWire' });
  assert.deepEqual(punchLog.signalInfo, {
    signalStrength: 4,
    rssiDbm: -98,
    snr: 6.5,
    hopCount: 1,
  });

  const cellDisc: CellularLogPayload = {
    macAddress: '1234567890ab',
    text: 'spe01 disconnected client: SIM7020',
    signalInfo: { kind: 'Disconnected' },
  };
  const mshTimeout: MeshtasticLogPayload = {
    macAddress: 'deadbeef',
    text: 'msh01 timed out',
    signalInfo: { kind: 'Disconnected' },
  };
  assert.deepEqual(cellDisc.signalInfo, { kind: 'Disconnected' });
  assert.deepEqual(mshTimeout.signalInfo, { kind: 'Disconnected' });
  assert.equal(mshTimeout.channel, undefined);
  assert.equal(mshTimeout.gatewayId, undefined);
});
