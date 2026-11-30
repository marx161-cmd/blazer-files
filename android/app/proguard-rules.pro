# JNI entry points: never rename or strip these (R8 is off today, but the
# rules must exist before it is switched on).
-keep class dev.blazer.files.NativeBridge { native <methods>; }
-keepclasseswithmembernames,includedescriptorclasses class * { native <methods>; }
