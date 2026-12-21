// Catalog parity: one set of Otzaria catalog cases (semantic/fixtures/catalog-parity/cases.json)
// that this Dart reader and the KitveiHakodesh app's C# reader (OtzariaSemanticCatalog.Parse,
// its --semantic-catalog-parity selftest) must both read the same way: the same profiles and
// files for a good catalog, a refusal for a broken one.
//
// SEFORIM_REGEN_CATALOG_PARITY=1 rewrites cases.json from the cases below (the expectations are
// this reader's own results; the C# reader is then checked against them).
import 'dart:convert';
import 'dart:io';

import 'package:seforim_search/otzaria_semantic.dart';
import 'package:test/test.dart';

import 'otzaria_lifecycle_test.dart' show catalog, profile, identityJson, fileEntry, bytes;

final _fixture = File('../../../../semantic/fixtures/catalog-parity/cases.json');

/// The fields both readers keep, in one canonical shape.
Map<String, dynamic> summary(SemanticModelCatalog c) {
  Map<String, dynamic> file(SemanticModelFile f) => {'name': f.name, 'size': f.size, 'sha256': f.sha256};
  final ids = c.profiles.keys.toList()..sort();
  return {
    'revision': c.revision,
    'recommended': c.recommended,
    'replaceLegacySelection': c.replaceLegacySelection,
    'profiles': [
      for (final id in ids)
        () {
          final p = c.profiles[id]!;
          final r = p.release;
          var base = r.baseUrl;
          while (base.endsWith('/')) {
            base = base.substring(0, base.length - 1);
          }
          final raw = jsonDecode(p.identity.rawJson) as Map<String, dynamic>;
          return {
            'id': p.id,
            'label': p.label,
            'familyId': p.identity.familyId,
            'vectorsTagPrefix': p.family.releaseTagPrefix,
            'baseUrl': base,
            // Otzaria compares these with != (so 4.0 passes as 4): written as whole numbers for both readers.
            'normalizationVersion': (raw['normalization_version'] as num).toInt(),
            'textVersion': (raw['embedding_text_version'] as num).toInt(),
            'files': [file(r.graph), file(r.tokenizer), file(r.identity), file(r.license), if (r.notice != null) file(r.notice!)],
          };
        }(),
    ],
  };
}

Object? read(String raw) {
  try {
    return summary(SemanticModelCatalog.parse(raw));
  } on FormatException {
    return 'reject';
  }
}

// `bundled` is Otzaria's shipped catalog as the fixture holds it; only the C# check compares it with the app's copy
// (OtzariaSemanticCatalog.Bundled). Refresh it from Otzaria's assets/semantic/catalog.json when Otzaria ships a new one.
/// The cases: Otzaria's shipped catalog (revision 2, as the app bundles it) plus built ones, each breaking one rule.
List<Map<String, dynamic>> buildCases(String bundled) {
  Map<String, dynamic> c(String name, String raw) => {'name': name, 'catalog': raw};
  final twoProfiles = catalog([profile(), profile(id: 'model-b', identity: identityJson(family: 'test/B'))],
      revision: 3, recommended: 'model-b');
  final withNotice = profile()..['notice'] = fileEntry('NOTICE', bytes('notice text'));
  Map<String, dynamic> top() => jsonDecode(catalog([profile()])) as Map<String, dynamic>;
  final legacy = top()..['replaceLegacySelection'] = true;
  // Otzaria checks the recipe numbers with != and schemaVersion with != 1: 4.0 / 1.0 pass in Dart.
  final decimals = identityJson()
      .replaceFirst('"normalization_version": 4', '"normalization_version": 4.0')
      .replaceFirst('"embedding_text_version": 3', '"embedding_text_version": 3.0')
      .replaceFirst('"max_tokens": 512', '"max_tokens": 512.0')
      .replaceFirst('"query_max_tokens": 128', '"query_max_tokens": 128.0');
  // embedding_dim goes through Otzaria's _int (must be an int): 8.0 is refused.
  final dimDecimal = identityJson().replaceFirstMapped(RegExp(r'"embedding_dim": (\d+)'), (m) => '"embedding_dim": ${m[1]}.0');
  final sameNames = profile()..['notice'] = fileEntry('LICENSE', bytes('notice text'));
  final sizeDecimal = profile();
  sizeDecimal['license'] = {...sizeDecimal['license'] as Map<String, dynamic>, 'size': 12.0};
  const origin = 'https://github.com/Otzaria/otzaria-semantic-search/releases/download';
  return [
    c('otzaria shipped catalog, revision 2', bundled),
    c('two profiles, second recommended', twoProfiles),
    c('notice file', catalog([withNotice])),
    c('replaceLegacySelection', jsonEncode(legacy)),
    c('unknown recipe', catalog([profile(identity: identityJson(chunk: 12345))])),
    c('recipe versions disagree', catalog([profile(identity: identityJson(textVersion: 2))])),
    c('bundled family', catalog([profile(identity: identityJson(family: 'otzaria/Meivin-Embed-QA491-native256'))])),
    c('untrusted origin',
        catalog([profile(baseUrl: 'https://example.com/Otzaria/otzaria-semantic-search/releases/download/x')])),
    c('latest tag', catalog([profile(baseUrl: 'https://github.com/Otzaria/otzaria-semantic-search/releases/download/latest')])),
    c('package checksum', catalog([profile()..['graph'] = fileEntry('model.onnx', bytes('other graph'))])),
    c('identity file', catalog([profile()..['identity'] = fileEntry('model.json', bytes('x'))])),
    c('bad slug', catalog([profile()..['id'] = 'Bad_ID'])),
    c('bad vectors prefix', catalog([profile()..['vectorReleasePrefix'] = 'vectors-x'])),
    c('duplicate family', catalog([profile(), profile(id: 'model-c')])),
    c('unknown recommended', catalog([profile()], recommended: 'nope')),
    c('schema 2', jsonEncode((jsonDecode(catalog([profile()])) as Map<String, dynamic>)..['schemaVersion'] = 2)),
    c('embedding dim 0', catalog([profile(identity: identityJson(dim: 0))])),
    c('bundled Pardes family', catalog([profile(identity: identityJson(family: 'otzaria/Pardes-QA491-int8-384'))])),
    c('base URL with a trailing slash', catalog([profile(baseUrl: '$origin/model-a/')])),
    c('percent-encoded tag', catalog([profile(baseUrl: '$origin/model-%61')])),
    c('base URL with a query', catalog([profile(baseUrl: '$origin/model-a?x=1')])),
    c('recipe numbers as decimals', catalog([profile(identity: decimals)])),
    c('embedding dim as a decimal', catalog([profile(identity: dimDecimal)])),
    c('schemaVersion 1.0', jsonEncode(top()..['schemaVersion'] = 1.0)),
    c('revision 0', catalog([profile()], revision: 0)),
    c('replaceLegacySelection not a bool', jsonEncode(top()..['replaceLegacySelection'] = 'yes')),
    c('recommended null', jsonEncode(top()..['recommended'] = null)),
    c('notice named like the license', catalog([sameNames])),
    c('file size 12.0', catalog([sizeDecimal])),
    c('empty label', catalog([profile()..['label'] = ''])),
    c('17 profiles',
        catalog([for (var i = 0; i < 17; i++) profile(id: 'model-$i', identity: identityJson(family: 'test/F$i'))])),
  ];
}

void main() {
  test('catalog parity cases: this reader gives the recorded result', () {
    if (Platform.environment['SEFORIM_REGEN_CATALOG_PARITY'] == '1') {
      final old = jsonDecode(_fixture.readAsStringSync()) as Map<String, dynamic>;
      final cases = buildCases(old['bundled'] as String);
      for (final k in cases) {
        k['expect'] = read(k['catalog'] as String);
      }
      _fixture.writeAsStringSync(
          '${const JsonEncoder.withIndent('  ').convert({'bundled': old['bundled'], 'cases': cases})}\n');
    }
    final doc = jsonDecode(_fixture.readAsStringSync()) as Map<String, dynamic>;
    final cases = (doc['cases'] as List).cast<Map<String, dynamic>>();
    expect(cases, hasLength(buildCases(doc['bundled'] as String).length), reason: 'cases.json is stale: regenerate');
    var good = 0, refused = 0;
    for (final k in cases) {
      final got = read(k['catalog'] as String);
      expect(got, k['expect'], reason: k['name'] as String);
      got == 'reject' ? refused++ : good++;
    }
    expect(good, greaterThanOrEqualTo(4));
    expect(refused, greaterThanOrEqualTo(10));
  });
}
