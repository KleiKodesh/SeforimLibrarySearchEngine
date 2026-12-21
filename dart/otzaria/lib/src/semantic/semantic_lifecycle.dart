/// The model and vector lifecycle of Otzaria's semantic search: where things
/// live, installing a model release (int8 or fp32), installing the vectors of
/// a library version (a base, or a delta chain), switching models (model and
/// vectors change together), and the user's settings (model, quantization,
/// update frequency, last update).
///
/// Two modes, one code path: tandem (the folders of an installed Otzaria /
/// Pardes / Zayit are used in place; their app downloads and updates) and
/// standalone (the host passes its own [SemanticPaths.root] beside the app).
library;

import 'dart:convert';
import 'dart:io';

import 'package:otzaria/src/semantic/semantic_catalog.dart';
import 'package:otzaria/src/semantic/semantic_disk.dart';
import 'package:otzaria/src/semantic/semantic_download.dart';
import 'package:otzaria/src/semantic/semantic_engine_models.dart';
import 'package:otzaria/src/semantic/semantic_failure.dart';
import 'package:seforim_search/src/otzaria/semantic_models.dart';
import 'package:otzaria/src/semantic/semantic_release_locator.dart';
import 'package:otzaria/src/semantic/semantic_zip.dart';

String _join(String a, String b) => '$a${Platform.pathSeparator}$b';

/// Model folders of Otzaria's earlier versions; removed once the current model
/// is installed and checked (only when the host owns the data, see
/// [SemanticLifecycle.ownsModels]).
const List<String> kLegacySemanticModelFolderNames = [
  'meivin-round2-onnx',
  'pardes107-onnx',
  'pardes107-windows-onnx',
];

/// Bytes of [dest] the downloader already holds under [resumeIdentity]
/// (`<dest>.part` with a matching `<dest>.part.id`), at most [size].
Future<int> semanticResumedBytes(String dest, String resumeIdentity, int size) async {
  final part = File('$dest.part'), id = File('$dest.part.id');
  if (!await part.exists() || !await id.exists() || await id.readAsString() != resumeIdentity) return 0;
  return (await part.length()).clamp(0, size);
}

Future<void> _deleteIfThere(String path) async {
  final f = File(path);
  if (await f.exists()) await f.delete();
}

/// Reads the free space of a folder's volume ([semanticDiskSpace] by default).
typedef SemanticDiskSpaceReader = Future<SemanticDiskSpace> Function(String path);

/// Throws `insufficientDiskSpace` when [needed] bytes do not fit on [dir]'s volume.
Future<void> ensureSemanticDiskSpace(SemanticDiskSpaceReader read, String dir, int needed) async {
  final info = await read(dir);
  if (info.freeBytes < 0 || needed <= 0) return;
  if (info.freeBytes < needed) {
    throw SemanticFailure(
        SemanticFailureKind.insufficientDiskSpace, 'needs $needed bytes, ${info.freeBytes} free');
  }
}

/// The folders of one semantic installation. [root] holds `vectors/`,
/// `vectors-download/` and `semantic-import/`; [modelsDirectory] the model
/// folders (Otzaria: its books folder).
class SemanticPaths {
  const SemanticPaths({required this.root, required this.modelsDirectory});
  final String root, modelsDirectory;

  String get vectorsDirectory => _join(root, 'vectors');
  String get vectorsDownloadDirectory => _join(root, 'vectors-download');
  String get settingsFile => _join(root, 'semantic-settings.json');
  String get catalogCacheFile => _join(root, kSemanticCatalogCacheFileName);
  String modelDirectory(String folder) => _join(modelsDirectory, folder);
}

/// A model the host can use: its release, its folder name, its graph and its identity text.
class SemanticModelTarget {
  const SemanticModelTarget(
      {required this.folder, required this.release, required this.quantization, this.vectorsIdentityJson});

  /// The bundled Meivin model (the only published quantization is int8). Its
  /// windowed vectors are of another recipe than the release's model.json:
  /// [windowsIdentityJson] is the identity they are made with (Otzaria ships it
  /// as `assets/semantic/meivin-qa491-windows-onnx/model.json`).
  static SemanticModelTarget meivin(
          {SemanticQuantization quantization = SemanticQuantization.int8, String? windowsIdentityJson}) =>
      SemanticModelTarget(
          folder: 'meivin-qa491-onnx',
          release: chooseRelease(kMeivinModelReleases, quantization),
          quantization: quantization,
          vectorsIdentityJson: windowsIdentityJson);

  /// A catalog profile (its one graph is the int8 query package).
  factory SemanticModelTarget.catalog(SemanticCatalogProfile p) =>
      SemanticModelTarget(folder: p.folder, release: p.release, quantization: SemanticQuantization.int8);

  final String folder;
  final SemanticModelRelease release;
  final SemanticQuantization quantization;

  /// The identity the family's vectors are made with when it is not the
  /// release's model.json (null = the model.json): the vector candidates, the
  /// install check and the identity to open with use it.
  final String? vectorsIdentityJson;

  /// The release of [preferred], or int8 when [preferred] is not published.
  static SemanticModelRelease chooseRelease(
      Map<SemanticQuantization, SemanticModelRelease?> releases, SemanticQuantization preferred) {
    final r = releases[preferred] ?? releases[SemanticQuantization.int8];
    if (r == null) throw const SemanticFailure(SemanticFailureKind.modelSourceNotConfigured, 'no model release');
    return r;
  }

  /// The vector family this model's vectors are published in.
  SemanticVectorsFamily get family => release.family ?? SemanticVectorsFamily.windows;
}

/// The model folder of [target] under [paths]: installs it from its release
/// (files downloaded into `<folder>.download`, each checked by size and SHA-256,
/// the graph + tokenizer against the identity's query package, then swapped in
/// whole), or checks an installed one.
class SemanticModelInstaller {
  SemanticModelInstaller(this.paths, this.download, {SemanticDiskSpaceReader? diskSpace})
      : diskSpace = diskSpace ?? semanticDiskSpace;
  final SemanticPaths paths;
  final SemanticFileDownloader download;
  final SemanticDiskSpaceReader diskSpace;

  String folderOf(SemanticModelTarget t) => paths.modelDirectory(t.folder);
  String graphPathOf(SemanticModelTarget t) => _join(folderOf(t), t.release.graph.name);
  String identityPathOf(SemanticModelTarget t) => _join(folderOf(t), t.release.identity.name);

  /// Whether every file of [t] is there with its published size (and, with
  /// [verifyHashes], SHA-256).
  Future<bool> isInstalled(SemanticModelTarget t, {bool verifyHashes = false, bool withPassageGraph = false}) async {
    for (final f in _files(t, withPassageGraph)) {
      final file = File(_join(folderOf(t), f.name));
      if (!await file.exists() || await file.length() != f.size) return false;
      if (verifyHashes && await semanticFileSha256(file.path) != f.sha256) return false;
    }
    return true;
  }

  List<SemanticModelFile> _files(SemanticModelTarget t, bool withPassageGraph) {
    final r = t.release;
    return [r.graph, r.tokenizer, r.identity, r.license, if (r.notice != null) r.notice!,
      if (withPassageGraph && r.passageGraph != null) r.passageGraph!];
  }

  /// Installs [t] (nothing to do when installed); returns the identity text.
  /// [withPassageGraph]: also the FP32 passage graph (for embedding passages).
  Future<String> install(SemanticModelTarget t,
      {bool withPassageGraph = false,
      SemanticCancelHandle? cancel,
      void Function(int received, int total)? onProgress}) async {
    if (await isInstalled(t, withPassageGraph: withPassageGraph)) {
      return File(identityPathOf(t)).readAsString();
    }
    final files = _files(t, withPassageGraph);
    final total = files.fold<int>(0, (s, f) => s + f.size);
    final staging = Directory('${folderOf(t)}.download');
    await staging.create(recursive: true);
    bool cancelled() => cancel?.isCancelled ?? false;
    final reuse = <String>{};
    var needed = 0;
    for (final f in files) {
      final existing = File(_join(folderOf(t), f.name));
      if (await existing.exists() &&
          await existing.length() == f.size &&
          await semanticFileSha256(existing.path, isCancelled: cancelled) == f.sha256) {
        reuse.add(f.name);
        needed += f.size; // copied into staging
      } else {
        final dest = _join(staging.path, f.name);
        needed += f.size - await semanticResumedBytes(dest, _resumeId(t.release, f), f.size);
      }
    }
    await ensureSemanticDiskSpace(diskSpace, staging.path, needed);
    var done = 0;
    for (final f in files) {
      cancel?.throwIfCancelled();
      final existing = File(_join(folderOf(t), f.name));
      final dest = _join(staging.path, f.name);
      if (reuse.contains(f.name)) {
        await existing.copy(dest);
      } else {
        final base = done;
        await _fetch(t.release, f, dest, (r) => onProgress?.call(base + r, total), cancelled);
      }
      done += f.size;
      onProgress?.call(done, total);
    }
    final identityJson = await File(_join(staging.path, t.release.identity.name)).readAsString();
    final identity = SemanticModelIdentity.parse(identityJson);
    final package = identity.packageFor(t.quantization) ?? identity.packageFor(SemanticQuantization.int8);
    if (package == null || onnxPackageChecksum([t.release.graph, t.release.tokenizer]) != package.checksum) {
      throw const SemanticFailure(
          SemanticFailureKind.modelIdentityMismatch, 'graph and tokenizer are not a query package of model.json');
    }
    await _swapIn(staging, Directory(folderOf(t)));
    return identityJson;
  }

  /// Downloads [f]; when that fails and the release publishes a zip of it
  /// (Otzaria's `tokenizer.json.zip`), the zip is downloaded and its one entry
  /// extracted and checked by size and SHA-256 instead.
  static String _resumeId(SemanticModelRelease release, SemanticModelFile f) => '${release.urlOf(f)}#${f.sha256}';

  Future<void> _fetch(SemanticModelRelease release, SemanticModelFile f, String dest, void Function(int) progress,
      bool Function() cancelled) async {
    try {
      await download(
          url: release.urlOf(f),
          destPath: dest,
          resumeIdentity: _resumeId(release, f),
          expectedSize: f.size,
          expectedSha256: f.sha256,
          onProgress: (r, _) => progress(r),
          isCancelled: cancelled);
      return;
    } catch (e) {
      final zipped = f.zipped;
      if (zipped == null || cancelled() || (e is SemanticFailure && e.kind == SemanticFailureKind.cancelled)) rethrow;
      for (final p in [dest, '$dest.part', '$dest.part.id']) {
        await _deleteIfThere(p);
      }
      try {
        await _fetchZipped(release, f, zipped, dest, progress, cancelled);
      } on SemanticFailure catch (z) {
        // as Otzaria: the zip's failure is thrown; the plain file's is kept in its message
        if (z.kind == SemanticFailureKind.cancelled) rethrow;
        throw SemanticFailure(z.kind, '${z.message} (after ${f.name}: $e)'.trim(), z.field);
      }
    }
  }

  Future<void> _fetchZipped(SemanticModelRelease release, SemanticModelFile f, SemanticModelFile zipped, String dest,
      void Function(int) progress, bool Function() cancelled) async {
    final partial = File(dest);
    final archive = '$dest.zip.part';
    try {
      await download(
          url: release.urlOf(zipped),
          destPath: archive,
          resumeIdentity: '${release.urlOf(zipped)}#${zipped.sha256}',
          expectedSize: zipped.size,
          expectedSha256: zipped.sha256,
          onProgress: (r, _) => progress(r),
          isCancelled: cancelled);
      if (!await extractSingleZipEntry(archive, f.name, f.size, dest) ||
          await semanticFileSha256(dest, isCancelled: cancelled) != f.sha256) {
        if (await partial.exists()) await partial.delete();
        throw SemanticFailure(
            SemanticFailureKind.checksumMismatch, '${zipped.name} does not hold the published ${f.name}');
      }
    } finally {
      for (final p in [archive, '$archive.part', '$archive.part.id']) {
        await _deleteIfThere(p);
      }
    }
  }

  /// Removes Otzaria's earlier model folders ([kLegacySemanticModelFolderNames])
  /// once [t] is installed and its graph and tokenizer check out by SHA-256. A
  /// folder is removed only when it holds nothing but model files (no user
  /// data, no vector set). Returns the folders removed.
  Future<List<String>> removeLegacyModels(SemanticModelTarget t, {SemanticCancelHandle? cancel}) async {
    bool cancelled() => cancel?.isCancelled ?? false;
    final owned = <Directory>[];
    for (final name in kLegacySemanticModelFolderNames) {
      if (name == t.folder) continue;
      final d = Directory(paths.modelDirectory(name));
      if (await d.exists() && await _onlyModelFiles(d)) owned.add(d);
    }
    if (owned.isEmpty || cancelled() || !await isInstalled(t)) return const [];
    for (final f in [t.release.graph, t.release.tokenizer]) {
      if (cancelled() || await semanticFileSha256(_join(folderOf(t), f.name), isCancelled: cancelled) != f.sha256) {
        return const [];
      }
    }
    final removed = <String>[];
    for (final d in owned) {
      if (cancelled()) break;
      try {
        await d.delete(recursive: true);
        removed.add(d.path);
      } on FileSystemException {
        // in use: left for the next install
      }
    }
    return removed;
  }

  static final _modelFileName = RegExp(r'^(.*\.onnx(\.data)?|tokenizer\.json(\.zip)?|model\.json|LICENSE.*|NOTICE.*|.*\.part|.*\.part\.id)$');

  static Future<bool> _onlyModelFiles(Directory d) async {
    await for (final e in d.list(followLinks: false)) {
      if (e is! File) return false;
      final name = e.uri.pathSegments.last;
      if (!_modelFileName.hasMatch(name)) return false;
    }
    return true;
  }

  /// Replaces [target] with [staging]: the old folder is renamed aside first, so a
  /// failure leaves one of the two whole.
  static Future<void> _swapIn(Directory staging, Directory target) async {
    final old = Directory('${target.path}.old');
    if (await old.exists()) await old.delete(recursive: true);
    if (await target.exists()) await target.rename(old.path);
    try {
      await staging.rename(target.path);
    } on FileSystemException {
      if (await old.exists() && !await target.exists()) await old.rename(target.path);
      rethrow;
    }
    if (await old.exists()) await old.delete(recursive: true);
  }

  /// Removes a model folder no longer selected (switching away from it).
  Future<void> remove(SemanticModelTarget t) async {
    final d = Directory(folderOf(t));
    if (await d.exists()) await d.delete(recursive: true);
  }
}

/// Installs one vector release segment (the backend's `installVectors`).
typedef SemanticSegmentInstaller = Future<SemanticInstallSummary> Function(SemanticInstallRequest request,
    {required SemanticCancelHandle cancel});

/// What an update will install: a base, or a delta chain from the installed version.
class SemanticVectorsPlan {
  const SemanticVectorsPlan(this.target, this.steps);

  /// The base release of the target version (its identity).
  final SemanticVectorsRelease target;

  /// The releases to install, in order: `[target]`, or the deltas.
  final List<SemanticVectorsRelease> steps;
  bool get isDelta => steps.isNotEmpty && steps.first.isDelta;
  int get downloadSize => steps.fold(0, (s, r) => s + r.downloadSize);
}

/// Brings a vectors directory to a library version.
class SemanticVectorsUpdater {
  SemanticVectorsUpdater(
      {required this.paths,
      required this.locator,
      required this.download,
      required this.installSegment,
      this.staged,
      SemanticDiskSpaceReader? diskSpace})
      : diskSpace = diskSpace ?? semanticDiskSpace;
  final SemanticDiskSpaceReader diskSpace;
  final SemanticPaths paths;
  final SemanticVectorsReleaseLocator locator;
  final SemanticFileDownloader download;
  final SemanticSegmentInstaller installSegment;
  final SemanticStagedImport? staged;

  /// The plan to reach [libraryVersion]; null when no release is published.
  /// [installed]: the set's current state (from `vectorsInfo`); a delta chain
  /// is used only when the installed set has the target's identity.
  Future<SemanticVectorsPlan?> plan(int libraryVersion,
      {String? libraryTag,
      required List<SemanticVectorsCandidate> candidates,
      SemanticVectorsSummary installed = SemanticVectorsSummary.absent,
      bool offline = false}) async {
    if (candidates.isEmpty) throw const SemanticFailure(SemanticFailureKind.invalidInput, 'no vector candidates');
    Future<SemanticVectorsRelease?> online() =>
        locator.findForLibraryVersion(libraryVersion, libraryTag: libraryTag, candidates: candidates);
    final s = staged;
    final target =
        s == null ? (offline ? throw const SemanticFailure(SemanticFailureKind.offline) : await online()) : await s.locate(libraryVersion, offline: offline, candidates: candidates, online: online);
    if (target == null) return null;
    if (installed.present &&
        installed.identityDigest == target.identityDigest &&
        installed.libraryVersion == target.toLibraryVersion) {
      return SemanticVectorsPlan(target, const []);
    }
    if (!offline &&
        installed.present &&
        installed.identityDigest.isNotEmpty &&
        installed.identityDigest == target.identityDigest &&
        installed.libraryVersion < target.toLibraryVersion) {
      final chain = await locator.findDeltaChain(target: target, installedVersion: installed.libraryVersion);
      if (chain != null && chain.isNotEmpty) return SemanticVectorsPlan(target, chain);
    }
    return SemanticVectorsPlan(target, [target]);
  }

  /// Downloads and installs [plan]'s steps into the vectors directory, checked
  /// against [modelIdentityJson]. Each install is atomic: a failure or a cancel
  /// leaves the last installed generation. Downloads are removed after install.
  Future<List<SemanticInstallSummary>> apply(SemanticVectorsPlan plan,
      {required String modelIdentityJson,
      required SemanticCancelHandle cancel,
      void Function(int received, int total)? onProgress}) async {
    final out = <SemanticInstallSummary>[];
    final total = plan.downloadSize;
    await Directory(paths.vectorsDownloadDirectory).create(recursive: true);
    await ensureSemanticDiskSpace(diskSpace, paths.vectorsDownloadDirectory, await _needed(plan));
    var done = 0;
    for (final step in plan.steps) {
      cancel.throwIfCancelled();
      final dir = Directory(paths.vectorsDownloadDirectory);
      await dir.create(recursive: true);
      final parts = <String>[];
      for (final f in step.files) {
        final dest = _join(dir.path, f.name);
        final base = done;
        await download(
            url: f.downloadUrl,
            destPath: dest,
            resumeIdentity: _resumeId(step, f),
            expectedSize: f.size,
            expectedSha256: f.sha256,
            onProgress: (r, _) => onProgress?.call(base + r, total),
            isCancelled: () => cancel.isCancelled);
        done += f.size;
        parts.add(dest);
      }
      final segment = parts.length == 1 ? parts.single : await _joinParts(parts, _join(dir.path, step.segmentFileName));
      cancel.throwIfCancelled();
      out.add(await installSegment(
          SemanticInstallRequest(
              vectorsDir: paths.vectorsDirectory,
              segmentPath: segment,
              manifestJson: step.manifestJson,
              publishedManifestSha256: step.publishedManifestSha256,
              modelIdentityJson: modelIdentityJson),
          cancel: cancel));
      for (final p in {...parts, segment}) {
        final f = File(p);
        if (await f.exists()) await f.delete();
      }
    }
    return out;
  }

  /// Bytes the plan needs on disk at its peak: every step's segment stays
  /// installed, while a step's downloads (and their joined copy, for a split
  /// segment) are removed after it; resumed bytes already on disk count.
  Future<int> _needed(SemanticVectorsPlan plan) async {
    var installed = 0, peak = 0;
    for (final step in plan.steps) {
      var downloads = 0, sum = 0;
      for (final f in step.files) {
        final dest = _join(paths.vectorsDownloadDirectory, f.name);
        downloads += f.size - await semanticResumedBytes(dest, _resumeId(step, f), f.size);
        sum += f.size;
      }
      final joined = step.files.length > 1 ? sum : 0;
      final need = installed + downloads + joined + step.segmentUncompressedSize;
      if (need > peak) peak = need;
      installed += step.segmentUncompressedSize;
    }
    return peak;
  }

  static String _resumeId(SemanticVectorsRelease step, SemanticVectorsFile f) =>
      '${step.releaseTag}/${f.name}#${f.sha256}';

  static Future<String> _joinParts(List<String> parts, String dest) async {
    final sink = File(dest).openWrite();
    try {
      for (final p in parts) {
        await sink.addStream(File(p).openRead());
      }
    } finally {
      await sink.close();
    }
    return dest;
  }
}

/// The user's semantic settings, in [SemanticPaths.settingsFile]: the chosen
/// model folder and quantization, the update frequency and the last install.
class SemanticSettings {
  const SemanticSettings(
      {this.modelFolder,
      this.quantization = SemanticQuantization.int8,
      this.frequency = SemanticUpdateFrequency.withLibrary,
      this.lastUpdate});
  final String? modelFolder;
  final SemanticQuantization quantization;
  final SemanticUpdateFrequency frequency;
  final DateTime? lastUpdate;

  SemanticSettings copyWith(
          {String? modelFolder,
          SemanticQuantization? quantization,
          SemanticUpdateFrequency? frequency,
          DateTime? lastUpdate}) =>
      SemanticSettings(
          modelFolder: modelFolder ?? this.modelFolder,
          quantization: quantization ?? this.quantization,
          frequency: frequency ?? this.frequency,
          lastUpdate: lastUpdate ?? this.lastUpdate);

  Map<String, Object?> toJson() => {
        'modelFolder': modelFolder,
        'quantization': quantization.name,
        'frequency': frequency.storageValue,
        'lastUpdate': lastUpdate?.toUtc().toIso8601String(),
      };

  factory SemanticSettings.fromJson(Map<String, dynamic> j) => SemanticSettings(
      modelFolder: j['modelFolder'] as String?,
      quantization: SemanticQuantization.parse(j['quantization'] as String?),
      frequency: SemanticUpdateFrequency.fromStorage(j['frequency'] as String?),
      lastUpdate: DateTime.tryParse(j['lastUpdate'] as String? ?? ''));

  static Future<SemanticSettings> load(String path) async {
    final f = File(path);
    if (!await f.exists()) return const SemanticSettings();
    try {
      final j = jsonDecode(await f.readAsString());
      return j is Map<String, dynamic> ? SemanticSettings.fromJson(j) : const SemanticSettings();
    } on FormatException {
      return const SemanticSettings();
    }
  }

  Future<void> save(String path) async {
    final tmp = File('$path.tmp');
    await tmp.parent.create(recursive: true);
    await tmp.writeAsString(jsonEncode(toJson()), flush: true);
    await tmp.rename(path);
  }
}

/// The outcome of [SemanticLifecycle.update].
class SemanticUpdateResult {
  const SemanticUpdateResult({required this.identityJson, required this.installs, required this.skipped});

  /// The identity the installed vectors are of: pass it to `open` with the model's graph.
  final String identityJson;
  final List<SemanticInstallSummary> installs;

  /// Why nothing was installed (`notDue`, `upToDate`, `notPublished`), null when something was.
  final String? skipped;
}

/// The whole flow: install the selected model, follow library versions (as
/// the update frequency allows), switch models (model + vectors together; the
/// settings change only after both are installed).
class SemanticLifecycle {
  SemanticLifecycle(
      {required this.paths,
      required this.models,
      required this.vectors,
      required this.vectorsInfo,
      this.consentGranted,
      required this.ownsModels,
      DateTime Function()? clock})
      : _now = clock ?? DateTime.now;

  /// Otzaria's consent: false stops every download and install with
  /// `consentRequired` (checked before each step). Null = no consent asked.
  final bool Function()? consentGranted;

  /// Whether the models folder is this host's (standalone, or Otzaria itself):
  /// then the legacy model folders are removed after an install. A tandem host
  /// using another app's folders passes false and never deletes there. Required:
  /// deleting in a folder is always the host's explicit choice.
  final bool ownsModels;

  /// The legacy model folders go only once the installed vectors are of [target]
  /// (after its vectors are installed or found up to date), and only when the
  /// host owns the models folder.
  Future<void> _removeLegacy(SemanticModelTarget target, SemanticCancelHandle cancel) async {
    if (ownsModels && !cancel.isCancelled) await models.removeLegacyModels(target, cancel: cancel);
  }

  void _checkConsent() {
    final c = consentGranted;
    if (c != null && !c()) throw const SemanticFailure(SemanticFailureKind.consentRequired);
  }
  final SemanticPaths paths;
  final SemanticModelInstaller models;
  final SemanticVectorsUpdater vectors;

  /// The backend's `vectorsInfo`.
  final Future<SemanticVectorsSummary> Function(String vectorsDir) vectorsInfo;
  final DateTime Function() _now;

  /// Brings [target]'s model and vectors to [libraryVersion]. A routine update
  /// ([force] false) of a set that is whole for [target] honours the update
  /// frequency; a missing set, another model's set, or [force] always runs.
  Future<SemanticUpdateResult> update(SemanticModelTarget target, int libraryVersion,
      {String? libraryTag,
      bool force = false,
      bool offline = false,
      required SemanticCancelHandle cancel,
      void Function(int received, int total)? onProgress}) async {
    _checkConsent();
    final settings = await SemanticSettings.load(paths.settingsFile);
    final identityJson = target.vectorsIdentityJson ?? await models.install(target, cancel: cancel);
    if (target.vectorsIdentityJson != null) await models.install(target, cancel: cancel);
    _checkConsent();
    final identity = SemanticModelIdentity.parse(identityJson);
    final installed = await vectorsInfo(paths.vectorsDirectory);
    final sameModel = installed.present && installed.modelFamilyId == identity.familyId;
    if (!force &&
        sameModel &&
        !isSemanticRoutineUpdateDue(frequency: settings.frequency, lastUpdate: settings.lastUpdate, now: _now())) {
      return SemanticUpdateResult(identityJson: identityJson, installs: const [], skipped: 'notDue');
    }
    final plan = await vectors.plan(libraryVersion,
        libraryTag: libraryTag,
        candidates: [
          (family: target.family, modelFamilyId: identity.familyId, chunkingIdentity: identity.chunkingIdentity)
        ],
        installed: sameModel ? installed : SemanticVectorsSummary.absent,
        offline: offline);
    if (plan == null) return SemanticUpdateResult(identityJson: identityJson, installs: const [], skipped: 'notPublished');
    if (plan.steps.isEmpty) {
      await settings.copyWith(modelFolder: target.folder, quantization: target.quantization).save(paths.settingsFile);
      await _removeLegacy(target, cancel);
      return SemanticUpdateResult(identityJson: identityJson, installs: const [], skipped: 'upToDate');
    }
    _checkConsent();
    final installs = await vectors.apply(plan, modelIdentityJson: identityJson, cancel: cancel, onProgress: onProgress);
    await settings
        .copyWith(modelFolder: target.folder, quantization: target.quantization, lastUpdate: _now())
        .save(paths.settingsFile);
    await _removeLegacy(target, cancel);
    return SemanticUpdateResult(identityJson: identityJson, installs: installs, skipped: null);
  }

  /// Switches to [target]: its model and its vectors for [libraryVersion] are
  /// installed (always, whatever the frequency), then the settings point at it.
  /// [previous]: the model switched from; its folder is removed when [removePrevious].
  Future<SemanticUpdateResult> switchModel(SemanticModelTarget target, int libraryVersion,
      {String? libraryTag,
      SemanticModelTarget? previous,
      bool removePrevious = false,
      bool offline = false,
      required SemanticCancelHandle cancel,
      void Function(int received, int total)? onProgress}) async {
    final r = await update(target, libraryVersion,
        libraryTag: libraryTag, force: true, offline: offline, cancel: cancel, onProgress: onProgress);
    if (r.skipped == 'notPublished') {
      throw SemanticFailure(SemanticFailureKind.artifactNotPublished,
          'no vectors of ${target.folder} for library version $libraryVersion');
    }
    if (removePrevious && previous != null && previous.folder != target.folder) await models.remove(previous);
    return r;
  }
}
