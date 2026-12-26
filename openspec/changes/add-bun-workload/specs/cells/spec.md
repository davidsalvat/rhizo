# cells

## ADDED Requirements

### Requirement: Programs of many segments
The kernel SHALL load executables and interpreters of up to 128 loadable
segments, and SHALL refuse one with more with an error that says so. It
SHALL NOT allocate memory from a number of segments the file claims: each is
checked before it is kept. A program of up to 8 segments SHALL need no
allocation for them.

#### Scenario: A compiled program
- **WHEN** a program of 64 segments is loaded
- **THEN** every segment is mapped with its bytes and permissions

#### Scenario: One segment too many
- **WHEN** a file has 129 loadable segments
- **THEN** loading fails with the error for too many segments and no cell is created

#### Scenario: Overlap past the eighth segment
- **WHEN** a segment after the eighth shares a page with any other
- **THEN** loading fails with the error for a bad segment

### Requirement: Program headers past the first page
The kernel SHALL start a program from the cell's files whose program headers
end within the first two pages of its file.

#### Scenario: Seventy-three headers
- **WHEN** a program whose 73 program headers end past byte 4096 is started
- **THEN** it runs as one whose headers lie in the first page does
