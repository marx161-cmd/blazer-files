/*
 * Copyright (C) 2024 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */
package dev.blazer.files.picker

import android.content.ComponentName
import android.content.Intent
import android.content.Intent.ACTION_GET_CONTENT
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.os.Build
import android.os.ext.SdkExtensions
import android.provider.MediaStore.ACTION_PICK_IMAGES

/**
 * Returns the ComponentName for the Photopicker on the device that handles the GET_CONTENT action.
 *
 * Lifted from crDroid's `com.android.documentsui.util.ComponentUtils` (Apache-2.0); the only
 * changes are the package, the removal of the DEBUG-gated log (and with it the SharedMinimal
 * dependency) and the class reference to our TrampolineActivity.
 */
fun getPhotopickerGetContentComponentNameForType(
    packageManager: PackageManager,
    type: String?,
): ComponentName? {
    // Intent.ACTION_PICK_IMAGES is only available from SdkExtensions v2 onwards.
    if (SdkExtensions.getExtensionVersion(Build.VERSION_CODES.R) < 2) {
        return null
    }

    val pickImagesIntent = Intent(ACTION_PICK_IMAGES).apply { addCategory(Intent.CATEGORY_DEFAULT) }
    val photopickerComponentName: ComponentName? = pickImagesIntent.resolveActivity(packageManager)

    val photopickerGetContentIntent = Intent(ACTION_GET_CONTENT).apply {
        setType(type)
        setPackage(photopickerComponentName?.packageName)
    }
    val photopickerGetContentComponent: ComponentName? =
        photopickerGetContentIntent.resolveActivity(packageManager)

    if (!isComponentEnabled(packageManager, photopickerGetContentComponent)) {
        return null
    }
    return photopickerGetContentComponent
}

private fun isComponentEnabled(
    packageManager: PackageManager,
    componentName: ComponentName?,
): Boolean {
    if (componentName == null) {
        return false
    }

    return when (packageManager.getComponentEnabledSetting(componentName)) {
        PackageManager.COMPONENT_ENABLED_STATE_ENABLED -> true
        PackageManager.COMPONENT_ENABLED_STATE_DEFAULT -> {
            packageManager.getPackageInfo(
                componentName.packageName,
                PackageManager.GET_ACTIVITIES,
            )?.let { packageInfo: PackageInfo ->
                if (packageInfo.activities == null) {
                    return false
                }
                for (info in packageInfo.activities) {
                    if (info.name == componentName.className) {
                        return info.enabled
                    }
                }
            }
            false
        }
        else -> false
    }
}
