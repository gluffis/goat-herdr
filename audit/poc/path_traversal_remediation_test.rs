/// Remediation test for path traversal vulnerability (003)
/// Verifies that the sanitize_path function properly blocks traversal attempts
/// and correctly handles relative paths by joining them with the worktree base.

use std::path::PathBuf;

// Copy the sanitize_path and normalize_path functions for testing
fn normalize_path(path: &std::path::Path) -> PathBuf {
    let mut components = path.components().peekable();
    let mut normalized = PathBuf::new();
    
    while let Some(component) = components.next() {
        match component {
            std::path::Component::CurDir => {
                continue;
            }
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component);
                }
            }
            _ => {
                normalized.push(component);
            }
        }
    }
    
    normalized
}

fn sanitize_path(path: &std::path::Path, worktree_base: &std::path::Path) -> Option<PathBuf> {
    // Join relative paths with the worktree base to get the full path
    let full_path = worktree_base.join(path);
    
    // Normalize the path by resolving . and .. components without canonicalizing
    // (don't require the path to exist on disk)
    let normalized = normalize_path(&full_path);
    
    // Check if the normalized path is within the worktree base
    if normalized.starts_with(worktree_base) {
        Some(normalized)
    } else {
        None
    }
}

fn main() {
    // Set up worktree base directory
    let worktree_base = PathBuf::from("/home/user/projects/goat-herdr");
    
    println!("Testing path traversal remediation...");
    println!("Worktree base: {:?}", worktree_base);
    
    let mut all_passed = true;
    
    // Test 1: Malicious path traversal with .. (should be blocked)
    let malicious_path = PathBuf::from("../../etc");
    let result = sanitize_path(&malicious_path, &worktree_base);
    if result.is_none() {
        println!("✓ Test 1 PASSED: ../../etc was correctly blocked");
    } else {
        println!("✗ Test 1 FAILED: ../../etc should have been blocked but got: {:?}", result);
        all_passed = false;
    }
    
    // Test 2: Malicious path traversal with more segments (should be blocked)
    let malicious_path2 = PathBuf::from("../../../etc/shadow");
    let result2 = sanitize_path(&malicious_path2, &worktree_base);
    if result2.is_none() {
        println!("✓ Test 2 PASSED: ../../../etc/shadow was correctly blocked");
    } else {
        println!("✗ Test 2 FAILED: ../../../etc/shadow should have been blocked but got: {:?}", result2);
        all_passed = false;
    }
    
    // Test 3: Absolute path that escapes (should be blocked)
    let absolute_escape = PathBuf::from("/etc/passwd");
    let result3 = sanitize_path(&absolute_escape, &worktree_base);
    if result3.is_none() {
        println!("✓ Test 3 PASSED: /etc/passwd was correctly blocked");
    } else {
        println!("✗ Test 3 FAILED: /etc/passwd should have been blocked but got: {:?}", result3);
        all_passed = false;
    }
    
    // Test 4: Normal relative path within worktree (should be allowed)
    // For relative paths, the function should join with base first
    let normal_path = PathBuf::from("src/app");
    let result4 = sanitize_path(&normal_path, &worktree_base);
    let expected4 = Some(worktree_base.join("src/app"));
    if result4 == expected4 {
        println!("✓ Test 4 PASSED: src/app was correctly allowed");
    } else {
        println!("✗ Test 4 FAILED: src/app should be {:?} but got {:?}", expected4, result4);
        all_passed = false;
    }
    
    // Test 5: Path with . components (should be normalized)
    let dot_path = PathBuf::from("src/./app/./mod.rs");
    let result5 = sanitize_path(&dot_path, &worktree_base);
    let expected5 = Some(worktree_base.join("src/app/mod.rs"));
    if result5 == expected5 {
        println!("✓ Test 5 PASSED: src/./app/./mod.rs was correctly normalized");
    } else {
        println!("✗ Test 5 FAILED: src/./app/./mod.rs should be {:?} but got {:?}", expected5, result5);
        all_passed = false;
    }
    
    // Test 6: Path with .. components within bounds (should be allowed)
    let parent_path = PathBuf::from("src/./../target");
    let result6 = sanitize_path(&parent_path, &worktree_base);
    let expected6 = Some(worktree_base.join("target"));
    if result6 == expected6 {
        println!("✓ Test 6 PASSED: src/./../target was correctly normalized");
    } else {
        println!("✗ Test 6 FAILED: src/./../target should be {:?} but got {:?}", expected6, result6);
        all_passed = false;
    }
    
    // Test 7: Path that would escape if not for bounds check (should be blocked)
    let escape_path = PathBuf::from("src/../../../etc");
    let result7 = sanitize_path(&escape_path, &worktree_base);
    if result7.is_none() {
        println!("✓ Test 7 PASSED: src/../../../etc was correctly blocked");
    } else {
        println!("✗ Test 7 FAILED: src/../../../etc should have been blocked but got: {:?}", result7);
        all_passed = false;
    }
    
    // Test 8: Path that escapes via absolute path (should be blocked)
    let absolute_escape2 = PathBuf::from("/home/user/projects/../../etc");
    let result8 = sanitize_path(&absolute_escape2, &worktree_base);
    if result8.is_none() {
        println!("✓ Test 8 PASSED: Path escaping via .. after absolute was correctly blocked");
    } else {
        println!("✗ Test 8 FAILED: Path escaping via .. should have been blocked but got: {:?}", result8);
        all_passed = false;
    }
    
    // Test 9: Edge case - path that goes exactly to worktree base (should be blocked)
    let base_path = PathBuf::from("..");
    let result9 = sanitize_path(&base_path, &worktree_base);
    if result9.is_none() {
        println!("✓ Test 9 PASSED: Path going above worktree base correctly blocked");
    } else {
        println!("✗ Test 9 FAILED: Path above worktree base should be blocked but got: {:?}", result9);
        all_passed = false;
    }
    
    // Test 10: Empty path should resolve to worktree base (should be allowed)
    let empty_path = PathBuf::from(".");
    let result10 = sanitize_path(&empty_path, &worktree_base);
    if result10 == Some(worktree_base.clone()) {
        println!("✓ Test 10 PASSED: . correctly resolved to worktree base");
    } else {
        println!("✗ Test 10 FAILED: . should resolve to {:?} but got {:?}", worktree_base, result10);
        all_passed = false;
    }
    
    println!();
    if all_passed {
        println!("=== ALL TESTS PASSED ===");
        std::process::exit(0);
    } else {
        println!("=== SOME TESTS FAILED ===");
        std::process::exit(1);
    }
}
