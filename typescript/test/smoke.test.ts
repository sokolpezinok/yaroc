import * as assert from 'node:assert/strict';
import { test } from 'node:test';
import { MqttClient, NodeInfo, SignalStrength, YarocEvent } from '../index';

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

test('SignalStrength exports runtime 0..4 levels and NodeInfo includes cpuTemperature', () => {
  assert.equal(SignalStrength.Disconnected, 0);
  assert.equal(SignalStrength.Weak, 1);
  assert.equal(SignalStrength.Fair, 2);
  assert.equal(SignalStrength.Good, 3);
  assert.equal(SignalStrength.Excellent, 4);

  const nodeInfo: NodeInfo = {
    name: 'Control 31',
    signalStrength: SignalStrength.Good,
    batteryPercentage: 84,
    cpuTemperature: 42.5,
    codes: [31],
  };

  const event: YarocEvent = { type: 'NodeInfos', payload: [nodeInfo] };
  if ('type' in event && event.type === 'NodeInfos') {
    assert.equal(event.payload[0].signalStrength, 3);
    assert.equal(event.payload[0].cpuTemperature, 42.5);
  } else {
    assert.fail('Expected NodeInfos YarocEvent');
  }
});
