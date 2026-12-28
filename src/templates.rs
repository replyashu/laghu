//! New-project templates. Versions live here so they are easy to bump.
use std::fs;
use std::path::Path;

const AGP: &str = "9.5.3";
const KOTLIN: &str = "2.5.0";
const GRADLE: &str = "9.9.4";
const SDK: &str = "37";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Template { Compose, KotlinViews, JavaViews }

impl Template {
    pub const ALL: [Template; 3] = [Template::Compose, Template::KotlinViews, Template::JavaViews];
    pub fn label(self) -> &'static str {
        match self { Template::Compose => "Kotlin with Jetpack Compose", Template::KotlinViews => "Kotlin with XML layouts", Template::JavaViews => "Java with XML layouts" }
    }
}

pub fn valid_package(p: &str) -> bool {
    p.split('.').count() >= 2 && p.split('.').all(|s| s.starts_with(|c: char| c.is_ascii_lowercase()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !crate::syntax::Lang::Java.keywords().contains(&s))
}

pub fn valid_name(n: &str) -> bool {
    !n.trim().is_empty() && n.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
}

/// Writes the project. `dir` must be empty or not exist yet.
pub fn create(dir: &Path, name: &str, pkg: &str, t: Template, sdk: Option<&Path>) -> Result<(), String> {
    if !valid_name(name) { return Err("Use letters, digits, spaces, - or _ in the app name.".into()) }
    if !valid_package(pkg) { return Err("The package name needs at least two lowercase parts, like com.example.app.".into()) }
    if fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) { return Err(format!("{} is not empty.", dir.display())) }
    let compose = t == Template::Compose;
    let put = |p: &str, s: &str| -> Result<(), String> {
        let f = dir.join(p);
        fs::create_dir_all(f.parent().unwrap()).and_then(|_| fs::write(&f, s)).map_err(|e| format!("{}: {e}", f.display()))
    };
    put("settings.gradle.kts", &format!(r#"pluginManagement {{
    repositories {{
        google()
        mavenCentral()
        gradlePluginPortal()
    }}
}}
dependencyResolutionManagement {{
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {{
        google()
        mavenCentral()
    }}
}}

rootProject.name = "{name}"
include(":app")
"#))?;
    // The Android plugin compiles Kotlin itself since 9.0; Compose still needs its compiler plugin.
    let compose_root = format!("    id(\"org.jetbrains.kotlin.plugin.compose\") version \"{KOTLIN}\" apply false\n");
    put("build.gradle.kts", &format!("plugins {{\n    id(\"com.android.application\") version \"{AGP}\" apply false\n{}}}\n", if compose { &compose_root } else { "" }))?;
    put("gradle.properties", "org.gradle.jvmargs=-Xmx2048m -Dfile.encoding=UTF-8\norg.gradle.caching=true\nandroid.useAndroidX=true\nandroid.nonTransitiveRClass=true\n")?;
    put(".gitignore", "*.iml\n.gradle/\nbuild/\nlocal.properties\n.DS_Store\n")?;
    if let Some(s) = sdk { put("local.properties", &format!("sdk.dir={}\n", s.display().to_string().replace('\\', "\\\\").replace(':', "\\:")))?; }
    let deps = if compose { r#"    implementation(platform("androidx.compose:compose-bom:2026.12.00"))
    implementation("androidx.activity:activity-compose:1.13.1")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui-tooling-preview")
    debugImplementation("androidx.compose.ui:ui-tooling")
"# } else { r#"    implementation("androidx.appcompat:appcompat:1.8.0")
    implementation("com.google.android.material:material:1.14.0")
"# };
    put("app/build.gradle.kts", &format!(r#"plugins {{
    id("com.android.application")
{}}}

android {{
    namespace = "{pkg}"
    compileSdk {{
        version = release({SDK}) {{ minorApiLevel = 2 }}
    }}

    defaultConfig {{
        applicationId = "{pkg}"
        minSdk = 24
        targetSdk = {SDK}
        versionCode = 1
        versionName = "1.0"
    }}

    buildTypes {{
        release {{
            isMinifyEnabled = false
        }}
    }}

    compileOptions {{
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }}
{}}}

dependencies {{
{deps}    testImplementation("junit:junit:4.13.2")
}}
"#, if compose { "    id(\"org.jetbrains.kotlin.plugin.compose\")\n" } else { "" }, if compose { "\n    buildFeatures {\n        compose = true\n    }\n" } else { "" }))?;
    let theme = if compose { "@android:style/Theme.Material.Light.NoActionBar" } else { "@style/Theme.App" };
    put("app/src/main/AndroidManifest.xml", &format!(r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android">

    <application
        android:allowBackup="true"
        android:icon="@drawable/ic_launcher"
        android:label="@string/app_name"
        android:supportsRtl="true"
        android:theme="{theme}">
        <activity
            android:name=".MainActivity"
            android:exported="true">
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
    </application>

</manifest>
"#))?;
    put("app/src/main/res/drawable/ic_launcher.xml", r##"<?xml version="1.0" encoding="utf-8"?>
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="48dp"
    android:height="48dp"
    android:viewportWidth="48"
    android:viewportHeight="48">
    <path android:fillColor="#C4532D" android:pathData="M8,4h32a4,4 0 0 1 4,4v32a4,4 0 0 1 -4,4h-32a4,4 0 0 1 -4,-4v-32a4,4 0 0 1 4,-4z" />
    <path android:fillColor="#FFFFFF" android:pathData="M18,14l16,10l-16,10z" />
</vector>
"##)?;
    let hello = if compose { "" } else { "    <string name=\"hello\">Hello, Android!</string>\n" };
    put("app/src/main/res/values/strings.xml", &format!("<resources>\n    <string name=\"app_name\">{name}</string>\n{hello}</resources>\n"))?;
    let src = format!("app/src/main/java/{}", pkg.replace('.', "/"));
    if compose {
        put(&format!("{src}/MainActivity.kt"), &format!(r#"package {pkg}

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.tooling.preview.Preview

class MainActivity : ComponentActivity() {{
    override fun onCreate(savedInstanceState: Bundle?) {{
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {{
            MaterialTheme {{
                Scaffold(modifier = Modifier.fillMaxSize()) {{ innerPadding ->
                    Greeting("Android", Modifier.padding(innerPadding))
                }}
            }}
        }}
    }}
}}

@Composable
fun Greeting(name: String, modifier: Modifier = Modifier) {{
    Text(text = "Hello, $name!", modifier = modifier)
}}

@Preview(showBackground = true)
@Composable
fun GreetingPreview() {{
    Greeting("Android")
}}
"#))?;
    } else {
        put("app/src/main/res/values/themes.xml", "<resources>\n    <style name=\"Theme.App\" parent=\"Theme.Material3.DayNight.NoActionBar\" />\n</resources>\n")?;
        put("app/src/main/res/layout/activity_main.xml", r#"<?xml version="1.0" encoding="utf-8"?>
<LinearLayout xmlns:android="http://schemas.android.com/apk/res/android"
    android:id="@+id/main"
    android:layout_width="match_parent"
    android:layout_height="match_parent"
    android:fitsSystemWindows="true"
    android:gravity="center"
    android:orientation="vertical"
    android:padding="24dp">

    <TextView
        android:id="@+id/greeting"
        android:layout_width="wrap_content"
        android:layout_height="wrap_content"
        android:text="@string/hello"
        android:textSize="22sp" />

</LinearLayout>
"#)?;
        if t == Template::KotlinViews {
            put(&format!("{src}/MainActivity.kt"), &format!("package {pkg}\n\nimport android.os.Bundle\nimport androidx.appcompat.app.AppCompatActivity\n\nclass MainActivity : AppCompatActivity() {{\n    override fun onCreate(savedInstanceState: Bundle?) {{\n        super.onCreate(savedInstanceState)\n        setContentView(R.layout.activity_main)\n    }}\n}}\n"))?;
        } else {
            put(&format!("{src}/MainActivity.java"), &format!("package {pkg};\n\nimport android.os.Bundle;\nimport androidx.appcompat.app.AppCompatActivity;\n\npublic class MainActivity extends AppCompatActivity {{\n    @Override\n    protected void onCreate(Bundle savedInstanceState) {{\n        super.onCreate(savedInstanceState);\n        setContentView(R.layout.activity_main);\n    }}\n}}\n"))?;
        }
    }
    put("gradle/wrapper/gradle-wrapper.properties", &format!("distributionBase=GRADLE_USER_HOME\ndistributionPath=wrapper/dists\ndistributionUrl=https\\://services.gradle.org/distributions/gradle-{GRADLE}-bin.zip\nnetworkTimeout=60000\nvalidateDistributionUrl=true\nzipStoreBase=GRADLE_USER_HOME\nzipStorePath=wrapper/dists\n"))?;
    put("gradlew", include_str!("../assets/gradlew"))?;
    put("gradlew.bat", include_str!("../assets/gradlew.bat"))?;
    fs::write(dir.join("gradle/wrapper/gradle-wrapper.jar"), include_bytes!("../assets/gradle-wrapper.jar")).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; fs::set_permissions(dir.join("gradlew"), fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn names() {
        assert!(valid_package("com.example.app"));
        for p in ["app", "com..a", "com.new.app", "Com.a", "com.1a"] { assert!(!valid_package(p), "{p}") }
        assert!(!valid_name("a\"b"));
    }
}
