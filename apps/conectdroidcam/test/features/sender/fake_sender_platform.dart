import 'dart:async';

import 'package:conectdroidcam/features/sender/data/sender_platform.dart';
import 'package:conectdroidcam/features/sender/domain/sender_models.dart';

class FakeSenderPlatform implements SenderPlatform {
  bool permissionGranted = false;
  bool grantOnRequest = true;
  int permissionRequests = 0;
  int previewStarts = 0;
  int streamStarts = 0;
  int streamStops = 0;
  VideoMode? lastStreamedMode;
  int? lastStreamedFps;
  final List<int> setFpsCalls = [];
  SenderException? startPreviewError;
  SenderException? startStreamingError;
  SenderException? setFpsError;
  SenderException? switchCameraError;
  bool front = false;
  bool canSwitch = true;
  final List<bool?> switchCalls = [];
  final List<bool> pairingAnswers = [];
  final List<String> unpaired = [];
  List<PairedComputer> paired = [];

  SenderCapabilities capabilities = const SenderCapabilities(
    fpsOptions: [15, 20, 30],
    modes: [
      ModeAvailability(mode: VideoMode.hd, available: true),
      ModeAvailability(mode: VideoMode(1920, 1080), available: true),
      ModeAvailability(
        mode: VideoMode.qhd,
        available: false,
        reason: 'sem codificador H.264 por hardware para 2560×1440',
      ),
      ModeAvailability(mode: VideoMode(1920, 1440), available: true),
      ModeAvailability(mode: VideoMode.uhd, available: true),
      ModeAvailability(
        mode: VideoMode(4000, 2256),
        available: true,
        maxFps: 20,
      ),
      ModeAvailability(
        mode: VideoMode(4000, 3000),
        available: false,
        reason: 'sem codificador H.264 por hardware para 4000×3000',
      ),
    ],
  );

  final _events = StreamController<SenderEvent>.broadcast();

  void emit(SenderEvent event) => _events.add(event);

  @override
  Future<bool> hasCameraPermission() async => permissionGranted;

  int settingsOpened = 0;

  @override
  Future<void> openAppSettings() async => settingsOpened++;

  bool micPermissionGranted = false;
  bool micGrantOnRequest = true;
  int micPermissionRequests = 0;
  bool microphoneOn = false;
  SenderException? setMicrophoneError;
  final List<bool> microphoneCalls = [];

  @override
  Future<bool> hasMicPermission() async => micPermissionGranted;

  @override
  Future<bool> requestMicPermission() async {
    micPermissionRequests++;
    micPermissionGranted = micGrantOnRequest;
    return micPermissionGranted;
  }

  @override
  Future<bool> setMicrophone(bool enabled) async {
    final error = setMicrophoneError;
    if (error != null) throw error;
    microphoneCalls.add(enabled);
    microphoneOn = enabled;
    return microphoneOn;
  }

  @override
  Future<bool> requestCameraPermission() async {
    permissionRequests++;
    permissionGranted = grantOnRequest;
    return permissionGranted;
  }

  @override
  Future<SenderCapabilities> listModes() async => capabilities;

  @override
  Future<List<LocalAddress>> localAddresses() async => const [
    LocalAddress(interfaceName: 'rmnet0', address: '10.0.0.5'),
    LocalAddress(interfaceName: 'wlan0', address: '192.168.0.7'),
  ];

  @override
  Future<PreviewInfo> startPreview() async {
    final error = startPreviewError;
    if (error != null) throw error;
    previewStarts++;
    return PreviewInfo(
      textureId: 1,
      width: 1280,
      height: 720,
      isFront: front,
      canSwitch: canSwitch,
    );
  }

  @override
  Future<PreviewInfo> switchCamera({bool? front}) async {
    final error = switchCameraError;
    if (error != null) throw error;
    switchCalls.add(front);
    this.front = front ?? !this.front;
    return PreviewInfo(
      textureId: 1,
      width: 1280,
      height: 720,
      isFront: this.front,
      canSwitch: canSwitch,
    );
  }

  @override
  Future<void> stopPreview() async {}

  @override
  Future<StreamInfo> startStreaming(VideoMode mode, int fps) async {
    final error = startStreamingError;
    if (error != null) throw error;
    streamStarts++;
    lastStreamedMode = mode;
    lastStreamedFps = fps;
    return StreamInfo(mode: mode, fps: fps, bitrateKbps: 3000, port: 47821);
  }

  @override
  Future<void> setFps(int fps) async {
    final error = setFpsError;
    if (error != null) throw error;
    setFpsCalls.add(fps);
  }

  @override
  Future<void> stopStreaming() async => streamStops++;

  @override
  Future<void> confirmPairing(bool accept) async => pairingAnswers.add(accept);

  @override
  Future<List<PairedComputer>> listPaired() async => paired;

  @override
  Future<void> unpair(String fingerprint) async {
    unpaired.add(fingerprint);
    paired = paired.where((c) => c.fingerprint != fingerprint).toList();
  }

  CameraControls controls = const CameraControls(
    zoomMin: 0.5,
    zoomMax: 8,
    focusSupported: true,
    exposureMin: -12,
    exposureMax: 12,
    exposureStep: 1 / 6,
    aeLockSupported: true,
    awbLockSupported: true,
    torchSupported: true,
  );
  final List<String> controlCalls = [];
  Object? controlsError;

  Future<CameraControls> _apply(String call, CameraControls next) async {
    final error = controlsError;
    if (error != null) throw error;
    controlCalls.add(call);
    controls = next;
    return next;
  }

  CameraControls _with({
    double? zoom,
    bool? focusLocked,
    int? exposure,
    bool? aeLock,
    bool? awbLock,
    bool? torch,
  }) => CameraControls(
    zoomMin: controls.zoomMin,
    zoomMax: controls.zoomMax,
    zoom: (zoom ?? controls.zoom).clamp(controls.zoomMin, controls.zoomMax),
    focusSupported: controls.focusSupported,
    focusLocked: focusLocked ?? controls.focusLocked,
    exposureMin: controls.exposureMin,
    exposureMax: controls.exposureMax,
    exposureStep: controls.exposureStep,
    exposure: (exposure ?? controls.exposure).clamp(
      controls.exposureMin,
      controls.exposureMax,
    ),
    aeLockSupported: controls.aeLockSupported,
    aeLock: aeLock ?? controls.aeLock,
    awbLockSupported: controls.awbLockSupported,
    awbLock: awbLock ?? controls.awbLock,
    torchSupported: controls.torchSupported,
    torch: torch ?? controls.torch,
  );

  @override
  Future<CameraControls> cameraControls() async => controls;

  @override
  Future<CameraControls> setZoom(double zoom) =>
      _apply('zoom $zoom', _with(zoom: zoom));

  @override
  Future<CameraControls> focusAt(double x, double y) =>
      _apply('focus $x $y', _with(focusLocked: true));

  @override
  Future<CameraControls> focusAuto() =>
      _apply('focusAuto', _with(focusLocked: false));

  @override
  Future<CameraControls> setExposure(int value) =>
      _apply('exposure $value', _with(exposure: value));

  @override
  Future<CameraControls> setAeLock(bool value) =>
      _apply('aeLock $value', _with(aeLock: value));

  @override
  Future<CameraControls> setAwbLock(bool value) =>
      _apply('awbLock $value', _with(awbLock: value));

  @override
  Future<CameraControls> setTorch(bool value) =>
      _apply('torch $value', _with(torch: value));

  @override
  Stream<SenderEvent> get events => _events.stream;
}
