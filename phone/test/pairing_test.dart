import 'package:cadence_phone/pairing.dart';
import 'package:flutter_test/flutter_test.dart';

final fp = 'ab' * 32;
const token = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';

String code({String v = '1', String host = '192.168.1.8', String port = '8765', String t = token, String? f, String name = 'My+Mac'}) =>
    'cadence://pair?v=$v&host=$host&port=$port&token=$t&fp=${f ?? fp}&name=$name';

void main() {
  test('parses a valid code and round-trips through storage', () {
    final p = Pairing.parse(code());
    expect([p.host, p.port, p.token, p.fingerprint, p.name], ['192.168.1.8', 8765, token, fp, 'My Mac']);
    expect(p.url.toString(), 'wss://192.168.1.8:8765/v1');
    final q = Pairing.fromJson(p.toJson());
    expect([q.host, q.port, q.token, q.fingerprint, q.name], [p.host, p.port, p.token, p.fingerprint, p.name]);
  });

  test('upper-case fingerprints are normalised', () {
    expect(Pairing.parse(code(f: fp.toUpperCase())).fingerprint, fp);
  });

  test('rejects malformed codes', () {
    for (final bad in [
      'https://example.com',
      'cadence://other?v=1',
      code(v: '2'),
      code(host: ''),
      code(port: '0'),
      code(port: 'x'),
      code(t: 'short'),
      code(f: 'zz' * 32),
      code(f: 'ab'),
    ]) {
      expect(() => Pairing.parse(bad), throwsFormatException, reason: bad);
    }
  });
}
