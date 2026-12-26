import * as assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  CellSignalInfo,
  CellularLogPayload,
  LoraSignalInfo,
  MeshtasticLogPayload,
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
  const mshSignalInfo: SignalInfo = { kind: 'Lora', info: loraSignalInfo };
  const nodeInfo: NodeInfo = {
    name: 'spe01',
    signalStrength: SignalStrength.Excellent,
    signalInfo: mshSignalInfo,
    batteryPercentage: 84,
    cpuTemperature: 42.5,
    codes: [31],
  };

  const event: YarocEvent = { type: 'NodeInfos', payload: [nodeInfo] };
  if ('type' in event && event.type === 'NodeInfos') {
    assert.equal(event.payload[0].signalStrength, 4);
    assert.equal(event.payload[0].cpuTemperature, 42.5);
    assert.deepEqual(event.payload[0].signalInfo, {
      kind: 'Lora',
      info: { signalStrength: 4, rssiDbm: -98, snr: 6.5, hopCount: 1 },
    });
  } else {
    assert.fail('Expected NodeInfos YarocEvent');
  }

  const networkType: NetworkType = 'Nr5g';
  const signalInfo: CellSignalInfo = {
    signalStrength: SignalStrength.Good,
    networkType,
    rsrpDbm: -85,
    snr: 12.0,
  };
  const cellNodeInfo: NodeInfo = {
    name: 'spe02',
    signalStrength: SignalStrength.Good,
    signalInfo: { kind: 'Cellular', info: signalInfo },
    codes: [],
  };
  assert.equal(cellNodeInfo.signalInfo?.kind, 'Cellular');
  if (cellNodeInfo.signalInfo?.kind === 'Cellular') {
    assert.equal(cellNodeInfo.signalInfo.info.rsrpDbm, -85);
  }

  const cellLog: CellularLogPayload = {
    macAddress: '1234567890ab',
    text: 'spe01 12:00:00',
    signalStrength: SignalStrength.Good,
    signalInfo,
  };
  const mshLog: MeshtasticLogPayload = {
    macAddress: 'deadbeef',
    text: 'msh01 12:00:00',
    signalStrength: SignalStrength.Excellent,
    signalInfo: loraSignalInfo,
    channel: 'LongFast',
    gatewayId: '!11223344',
  };
  const punchLog: SiPunchLog = {
    punch: { card: 1715004, code: 31, time: '2026-06-19T10:00:00+02:00', mode: 2 },
    latencyMs: 250,
    hostInfo: { name: 'msh01', macAddress: 'deadbeef' },
    signalInfo: loraSignalInfo,
  };
  assert.equal(cellLog.signalStrength, 3);
  assert.deepEqual(cellLog.signalInfo, {
    signalStrength: 3,
    networkType: 'Nr5g',
    rsrpDbm: -85,
    snr: 12.0,
  });
  assert.equal(mshLog.signalStrength, 4);
  assert.deepEqual(mshLog.signalInfo, {
    signalStrength: 4,
    rssiDbm: -98,
    snr: 6.5,
    hopCount: 1,
  });
  assert.deepEqual(punchLog.signalInfo, {
    signalStrength: 4,
    rssiDbm: -98,
    snr: 6.5,
    hopCount: 1,
  });

  const cellDisc: CellularLogPayload = {
    macAddress: '1234567890ab',
    text: 'spe01 disconnected client: SIM7020',
    signalStrength: SignalStrength.Disconnected,
  };
  const mshTimeout: MeshtasticLogPayload = {
    macAddress: 'deadbeef',
    text: 'msh01 timed out',
    signalStrength: SignalStrength.Disconnected,
  };
  assert.equal(cellDisc.signalStrength, 0);
  assert.equal(cellDisc.signalInfo, undefined);
  assert.equal(mshTimeout.signalStrength, 0);
  assert.equal(mshTimeout.signalInfo, undefined);
  assert.equal(mshTimeout.channel, undefined);
  assert.equal(mshTimeout.gatewayId, undefined);
});
