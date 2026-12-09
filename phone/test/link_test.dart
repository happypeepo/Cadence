// End-to-end: CadenceLink against the real Python receiver (cadence/phone/receiver.py) in stub mode.
@Timeout(Duration(seconds: 60))
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:cadence_phone/link.dart';
import 'package:cadence_phone/pairing.dart';
import 'package:flutter_test/flutter_test.dart';

late Process receiver;
late Pairing pairing;

Uint8List pcm(double seconds) {
  final n = (seconds * 16000).round();
  final b = ByteData(n * 2);
  for (var i = 0; i < n; i++) {
    b.setInt16(i * 2, (sin(i / 10) * 8000).round(), Endian.little);
  }
  return b.buffer.asUint8List();
}

Stream<Uint8List> frames(Uint8List audio) async* {
  for (var i = 0; i < audio.length; i += 640) {
    yield audio.sublist(i, min(i + 640, audio.length));
  }
}

void main() {
  setUpAll(() async {
    final free = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    final port = free.port;
    await free.close();
    final state = await Directory.systemTemp.createTemp('cadence-phone-test');
    receiver = await Process.start('uv', ['run', 'python', '-m', 'cadence.phone.receiver', '--port', '$port', '--state-dir', state.path],
        workingDirectory: '..');
    final ready = Completer<String>();
    receiver.stdout.transform(utf8.decoder).transform(const LineSplitter()).listen((line) {
      if (line.startsWith('cadence://') && !ready.isCompleted) ready.complete(line);
    });
    receiver.stderr.drain();
    final uri = await ready.future.timeout(const Duration(seconds: 30));
    // The URI carries the LAN IP; tests talk to loopback with the same token and fingerprint.
    final p = Pairing.parse(uri);
    pairing = Pairing(host: '127.0.0.1', port: p.port, token: p.token, fingerprint: p.fingerprint, name: p.name);
    // Wait until the server accepts connections.
    for (var i = 0; i < 50; i++) {
      try {
        (await Socket.connect('127.0.0.1', port)).destroy();
        break;
      } catch (_) {
        await Future.delayed(const Duration(milliseconds: 100));
      }
    }
  });

  tearDownAll(() => receiver.kill());

  test('utterance round trip and command ack', () async {
    final link = await CadenceLink.connect(pairing, device: 'test');
    expect(link.welcome['engine'], 'stub');
    final msgs = StreamIterator(link.messages);

    final ctrl = StreamController<Uint8List>();
    final id = link.startTalking(ctrl.stream, language: 'en');
    await ctrl.addStream(frames(pcm(1.5)));
    await ctrl.close(); // the recorder stopping
    await link.stopTalking();

    expect(await msgs.moveNext(), isTrue);
    expect(msgs.current['type'], 'transcript');
    expect(msgs.current['id'], id);
    expect(msgs.current['audio_s'], 1.5);
    expect(msgs.current['language'], 'en');

    link.command('new_line');
    expect(await msgs.moveNext(), isTrue);
    expect(msgs.current, {'type': 'ack', 'of': 'command', 'name': 'new_line'});
    await link.close();
    expect((await link.closed).code, isNotNull);
  });

  test('wrong token is rejected with 4001', () async {
    final bad = Pairing(host: pairing.host, port: pairing.port, token: 'x' * 43, fingerprint: pairing.fingerprint, name: '');
    await expectLater(CadenceLink.connect(bad), throwsA(isA<LinkClosed>().having((e) => e.code, 'code', 4001)));
  });

  test('a certificate with a different fingerprint is refused', () async {
    final wrongFp = Pairing(host: pairing.host, port: pairing.port, token: pairing.token, fingerprint: '00' * 32, name: '');
    await expectLater(CadenceLink.connect(wrongFp), throwsA(isA<HandshakeException>()));
  });
}
