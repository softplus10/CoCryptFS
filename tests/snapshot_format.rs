use simultafs::format::{
    header::{Algorithm, FormatError, SealedRegion},
    metadata::Timestamp,
    snapshot::{Catalog, CatalogObject, MAX_SNAPSHOTS, SnapshotInfo},
};

fn info() -> SnapshotInfo {
    SnapshotInfo {
        id: [1; 16],
        name: "saved".into(),
        created: Timestamp {
            seconds: 123,
            nanos: 4,
        },
        root: [2; 16],
        inodes: 3,
        logical_bytes: 1234,
    }
}
fn unchecked(catalog: &Catalog) -> Vec<u8> {
    let payload = postcard::to_allocvec(catalog).unwrap();
    let mut frame = b"COCFSSCT\x01\x00\x00\x00".to_vec();
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend(payload);
    frame
}

#[test]
fn catalog_requires_canonical_unique_names_ids_and_bounded_entries() {
    let catalog = Catalog {
        snapshots: vec![info()],
    };
    let encoded = catalog.encode().unwrap();
    assert_eq!(Catalog::decode(&encoded).unwrap(), catalog);
    for end in 0..encoded.len() {
        assert!(Catalog::decode(&encoded[..end]).is_err());
    }
    let mut old = encoded;
    old[8] = 2;
    assert_eq!(
        Catalog::decode(&old),
        Err(FormatError::UnsupportedVersion(2))
    );
    let mut invalid = Vec::new();
    for name in ["", ".", "..", "bad/name", "bad\0name"] {
        let mut i = info();
        i.name = name.into();
        invalid.push(Catalog { snapshots: vec![i] });
    }
    let mut i = info();
    i.name = "x".repeat(256);
    invalid.push(Catalog { snapshots: vec![i] });
    let mut i = info();
    i.id = [0; 16];
    invalid.push(Catalog { snapshots: vec![i] });
    let mut i = info();
    i.root = [0; 16];
    invalid.push(Catalog { snapshots: vec![i] });
    let mut i = info();
    i.inodes = 0;
    invalid.push(Catalog { snapshots: vec![i] });
    let mut i = info();
    i.created.nanos = 1_000_000_000;
    invalid.push(Catalog { snapshots: vec![i] });
    let mut other = info();
    other.name = "z".into();
    invalid.push(Catalog {
        snapshots: vec![info(), other],
    }); // repeated ID
    let mut other = info();
    other.id = [3; 16];
    invalid.push(Catalog {
        snapshots: vec![info(), other],
    }); // repeated name
    invalid.push(Catalog {
        snapshots: vec![info(); MAX_SNAPSHOTS + 1],
    });
    for catalog in invalid {
        assert!(catalog.encode().is_err());
        assert!(Catalog::decode(&unchecked(&catalog)).is_err());
    }
}

#[test]
fn encrypted_catalog_descriptor_binds_filesystem_location_algorithm_and_nonce() {
    let object = CatalogObject {
        protected: SealedRegion {
            algorithm: Algorithm {
                id: 1,
                parameters: vec![1],
            },
            nonce: vec![2; 24],
            ciphertext: vec![3; 32],
        },
    };
    let aad = object.aad(&[1; 16], "volume/snapshots/catalog").unwrap();
    assert_ne!(
        aad,
        object.aad(&[2; 16], "volume/snapshots/catalog").unwrap()
    );
    assert_ne!(
        aad,
        object.aad(&[1; 16], "other/snapshots/catalog").unwrap()
    );
    let mut changed = object.clone();
    changed.protected.algorithm.id = 2;
    assert_ne!(
        aad,
        changed.aad(&[1; 16], "volume/snapshots/catalog").unwrap()
    );
    let mut changed = object.clone();
    changed.protected.nonce[0] ^= 1;
    assert_ne!(
        aad,
        changed.aad(&[1; 16], "volume/snapshots/catalog").unwrap()
    );
    let bytes = object.encode().unwrap();
    assert_eq!(
        CatalogObject::decode(&bytes).unwrap().protected,
        object.protected
    );
}
