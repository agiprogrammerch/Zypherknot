package app.zypherknot

import android.accessibilityservice.AccessibilityService
import android.view.accessibility.AccessibilityEvent

/**
 * F5/F16 input relay (skeleton for M0.8).
 *
 * The service exists to declare `canPerformGestures` ([dispatchGesture] is the
 * API-24+ floor this project targets) and to observe window-state changes,
 * which double as the phone-side foreground-app signal. M3 drives the
 * touchpad/keyboard relay; M5 drives the KVM cursor overlay.
 */
class ZypherknotAccessibilityService : AccessibilityService() {

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // M3: packageName of window-state changes feeds F7-style context buttons.
    }

    override fun onInterrupt() {
        // No in-flight gesture to cancel in the skeleton.
    }
}