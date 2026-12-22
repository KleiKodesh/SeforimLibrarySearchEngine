import 'dart:convert';
import 'dart:ffi';

import 'package:ffi/ffi.dart';

import 'native.dart';

/// The holder of an index directory's update lock ([UpdateLock.owner]).
final class UpdateLockOwner {
  const UpdateLockOwner(this.pid, this.startedMs, this.phase, this.host, this.here);

  /// The holding process's id (0 when its record is being written).
  final int pid;

  /// When the hold started (Unix ms).
  final int startedMs;

  /// `writing` (an update or a writer), `merging` (the background merge) or
  /// `sidecar` (the engine's sidecar repair; it yields to [UpdateLock.take]).
  final String phase;

  /// The owner text the holder gave ([UpdateLock.take]); '' when none.
  final String host;

  /// True when the holder is this process.
  final bool here;
}

/// The update lock of an index directory (C ABI 70): ONE updater per
/// directory across processes, so Otzaria and Kitvei HaKodesh can use the
/// same index at once. Writers, the background merge and the engine's
/// sidecar repair take it themselves; take it yourself to keep a whole
/// multi-step update (many writers and commits) your own. Readers never take
/// it. The OS releases it when the process ends, however it ends. Another
/// process holding it: [take] throws a [SeforimEngineException] that
/// [isEngineBusy] recognizes.
final class UpdateLock implements Finalizable {
  UpdateLock._(this._handle) {
    _n.updateLockFreeFinalizer.attach(this, _handle, detach: this);
  }

  static SeforimNative get _n => SeforimNative.instance;
  Pointer<Void> _handle;

  /// Takes the update lock of [directory] (created if missing), or joins
  /// this process's hold. [owner]: plain text naming this program, shown to
  /// other processes by [ownerOf]. When the other process holds it for the
  /// engine's own sidecar repair, that repair is asked to stop and is waited
  /// for up to 2 s.
  static UpdateLock take(String directory, {String owner = ''}) {
    return using((a) {
      final (d, dl) = utf8Native(directory, a);
      final (o, ol) = utf8Native(owner, a);
      return UpdateLock._(_n.checkPtr(_n.updateLockTake(d, dl, o, ol)));
    });
  }

  /// Who holds the update lock of [directory]; null when it is free.
  static UpdateLockOwner? ownerOf(String directory) {
    final j = using((a) {
      final (d, dl) = utf8Native(directory, a);
      return jsonDecode(_n.takeString(_n.updateOwner(d, dl)));
    });
    if (j is! Map) return null;
    return UpdateLockOwner((j['pid'] as num).toInt(), (j['started_ms'] as num).toInt(), j['phase'] as String,
        (j['host'] as String?) ?? '', j['here'] == true);
  }

  /// True once [release] ran.
  bool get isReleased => _handle == nullptr;

  /// Releases this hold (the directory's lock goes when this process's last
  /// holder, a writer or the background merge included, lets go).
  void release() {
    if (_handle == nullptr) return;
    _n.updateLockFreeFinalizer.detach(this);
    _n.updateLockFree(_handle);
    _handle = nullptr;
  }
}
