# explored-data

## ADDED Requirements

### Requirement: A chart over a file
The page SHALL draw a chart block that names a file and its columns from a summary
of the file's rows made on the owner's computer, SHALL ask for the part that is
looked at without a model, and SHALL never lose the least and the most value of the
rows that a place stands for.

#### Scenario: One high value among millions
- **WHEN** a file of 50 million rows has one value far over the others, and all of it is in view
- **THEN** that value is seen in the chart

#### Scenario: A part of it
- **WHEN** the user chooses two dates
- **THEN** the chart shows the rows between them, and no request goes to a model

### Requirement: Whose files are read
The reader SHALL read only files of the task that the chart is in and of the folder
that the owner gave, SHALL change none of them, and SHALL give no cell the rows of
the owner's files.

#### Scenario: A link out of the folder
- **WHEN** a chart names a link in the owner's folder that leads out of it
- **THEN** the page says that there is no such file
